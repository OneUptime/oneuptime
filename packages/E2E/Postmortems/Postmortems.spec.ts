import { expect, Locator, Page, Route, test } from "@playwright/test";
import { escapeRegExp } from "Common/Utils/RegExpEscape";
import { randomUUID } from "crypto";
import fs from "fs/promises";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { describePageLanguages } from "../SuiteHelpers/LocaleChunks";

/*
 * Postmortems across every incident, in a browser, against the offline
 * fixture (Postmortems/Fixture): Incidents -> Postmortems, an incident's
 * Postmortem page, Incidents -> Action Items and Incidents -> Settings ->
 * Postmortem Statuses, each the production page beside its real side menu.
 *
 * The customer's ask: "is there any way I can view and filter postmortem
 * reports across all incidents - by team/owner, severity, postmortem report
 * status (not started, draft and a few custom statuses)?" And the
 * maintainer's: make postmortems easy to use and easy to understand, with
 * the advanced things out of the way. The fixture records every move the
 * pages send, so the tests check what was asked of the server as well as
 * what was drawn.
 */

const PROJECT: string = "/dashboard/10000000-0000-4000-8000-0000000000a1";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/postmortems-ui",
);

// The fixture's statuses and incidents, by number.
const statusId: (number: number) => string = (number: number): string => {
  return `a0000000-0000-4000-8000-00000000000${number}`;
};
const incidentId: (number: number) => string = (number: number): string => {
  return `b0000000-0000-4000-8000-00000000010${number}`;
};

const NOT_STARTED: string = statusId(1);
const DRAFT: string = statusId(2);
const COMPLETED: string = statusId(3);
const NOT_NEEDED: string = statusId(4);
const IN_REVIEW: string = statusId(5);

interface RecordedUpdate {
  model: string;
  id: string;
  data: Record<string, unknown>;
}

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(String(error));
  });
});

test.afterEach(({ page }: { page: Page }) => {
  // A page that threw while drawing is a bug even when the test passed.
  expect(pageErrors.get(page) || []).toEqual([]);
});

/*
 * The whole page, or - for an open menu or dialog, which is fixed to the
 * window - the window as it is seen.
 */
async function screenshot(
  page: Page,
  name: string,
  fullPage: boolean = true,
): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}.png`),
    fullPage: fullPage,
    animations: "disabled",
  });
}

/*
 * The list's first rows: as a table's rows, or - in a card narrower than
 * 48rem, beside the side menu at 768px - as cards (TableFit).
 */
async function openList(page: Page, query: string = ""): Promise<void> {
  await page.goto(`${PROJECT}/incidents/postmortems?page=list${query}`);
  await expect(
    page
      .locator("#postmortems-table-body > tr, #postmortems-table-body > div")
      .first(),
  ).toBeVisible();
}

/*
 * A day as a German list writes it, the Dashboard writing dates in the
 * reader's language (followLanguageForDates): "19. Okt.", or "19. Okt.
 * 2025" for another year's.
 */
const GERMAN_DECLARED_DAY: RegExp = /^\d{1,2}\. \S+( \d{4})?$/;

function row(page: Page, title: string): Locator {
  return page
    .locator("tbody tr")
    .filter({ has: page.getByText(title, { exact: true }) });
}

function rowStatus(page: Page, title: string): Locator {
  return row(page, title).getByTestId("postmortem-row-status-pill");
}

function count(page: Page, status: string): Locator {
  return page.getByTestId(`postmortem-status-count-${status}`);
}

function tile(page: Page, name: string): Locator {
  return page
    .getByTestId("postmortem-status-summary-cards")
    .getByRole("button", {
      name: new RegExp(`^${escapeRegExp(name)}: \\d+\\.`),
    });
}

async function updatesSent(page: Page): Promise<Array<RecordedUpdate>> {
  return await page.evaluate((): Array<RecordedUpdate> => {
    return (
      window as unknown as { __fixture: { updates: Array<RecordedUpdate> } }
    ).__fixture.updates;
  });
}

// The status id an update moved a postmortem to, however the ObjectID was serialised.
function movedTo(update: RecordedUpdate): string {
  const value: unknown = update.data["postmortemStatusId"];

  if (value && typeof value === "object") {
    return String((value as { value?: unknown }).value);
  }

  return String(value);
}

function dialog(page: Page): Locator {
  return page.getByTestId("modal");
}

// The owner rows the page wrote, as the fixture recorded them.
async function ownerSaves(
  page: Page,
): Promise<Array<{ model: string; data: Record<string, unknown> }>> {
  return await page.evaluate(
    (): Array<{ model: string; data: Record<string, unknown> }> => {
      return (
        window as unknown as {
          __fixture: {
            saves: Array<{ model: string; data: Record<string, unknown> }>;
          };
        }
      ).__fixture.saves.filter((save: { model: string }): boolean => {
        return (
          save.model === "IncidentOwnerUser" ||
          save.model === "IncidentOwnerTeam"
        );
      });
    },
  );
}

/*
 * How far the list's rows reach past their card: the table scrolls inside
 * its box, under the sticky View, when its columns need more room.
 */
async function tableOverflow(page: Page): Promise<number> {
  return await page.evaluate((): number => {
    const table: HTMLTableElement | null = document.querySelector("table");
    const box: HTMLElement | null = table?.parentElement || null;

    return box ? box.scrollWidth - box.clientWidth : 0;
  });
}

// A header cell's width, by its text.
async function columnWidth(page: Page, title: string): Promise<number> {
  const box: { width: number } | null = await page
    .locator("thead th")
    .filter({ hasText: title })
    .first()
    .boundingBox();

  return box?.width || 0;
}

test.describe("Incidents -> Postmortems", () => {
  test("lists every incident's postmortem, newest first, with a tile counting each status", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page);

    await expect(
      page.getByRole("heading", { name: "Postmortems", exact: true }),
    ).toBeVisible();

    // Three not started, a draft, one completed and one that needs none.
    await expect(count(page, NOT_STARTED)).toHaveText("3");
    await expect(count(page, DRAFT)).toHaveText("1");
    await expect(count(page, COMPLETED)).toHaveText("1");
    await expect(count(page, NOT_NEEDED)).toHaveText("1");

    await expect(page.locator("tbody tr")).toHaveCount(6);
    await expect(page.locator("tbody tr").first()).toContainText(
      "Checkout API errors after Postgres disk filled up",
    );
    await expect(
      rowStatus(page, "Checkout API errors after Postgres disk filled up"),
    ).toHaveText(/Draft/);
    await expect(rowStatus(page, "Payments webhook delays")).toHaveText(
      /Not Started/,
    );
    await expect(
      row(page, "Checkout API errors after Postgres disk filled up"),
    ).toContainText("Critical");

    // The list fits beside the side menu at a laptop's width.
    await expectNoSidewaysScroll(page);

    await screenshot(page, "list");
  });

  test("a tile lists only the postmortems it counts and lights; a second click lists them all again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page);
    await expect(count(page, NOT_STARTED)).toHaveText("3");

    await tile(page, "Not Started").click();

    await expect(page.locator("tbody tr")).toHaveCount(3);
    for (const title of [
      "Payments webhook delays",
      "Elevated 5xx on the public API gateway after the 14.0.80 deploy",
      "Background jobs backlog",
    ]) {
      await expect(rowStatus(page, title)).toHaveText(/Not Started/);
    }
    await expect(tile(page, "Not Started")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await expect(tile(page, "Draft")).toHaveAttribute("aria-pressed", "false");

    await screenshot(page, "list-not-started");

    await tile(page, "Not Started").click();

    await expect(page.locator("tbody tr")).toHaveCount(6);
    await expect(tile(page, "Not Started")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
  });

  test("a row's status moves its postmortem at once, and the counts follow", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page);
    await expect(count(page, NOT_NEEDED)).toHaveText("1");

    await rowStatus(page, "Payments webhook delays").click();

    // Every status a postmortem can move to, the one it is in ticked.
    await expect(page.getByRole("menuitemradio")).toHaveText([
      "Not Started",
      "Draft",
      "Completed",
      "Not Needed",
    ]);
    await expect(
      page.getByRole("menuitemradio", { name: "Not Started" }),
    ).toHaveAttribute("aria-checked", "true");

    await screenshot(page, "row-status-menu", false);

    await page.getByRole("menuitemradio", { name: "Not Needed" }).click();

    await expect(rowStatus(page, "Payments webhook delays")).toHaveText(
      /Not Needed/,
    );
    await expect(count(page, NOT_STARTED)).toHaveText("2");
    await expect(count(page, NOT_NEEDED)).toHaveText("2");

    const updates: Array<RecordedUpdate> = await updatesSent(page);

    expect(updates).toHaveLength(1);
    expect(updates[0]!.model).toBe("Incident");
    expect(updates[0]!.id).toBe(incidentId(2));
    expect(Object.keys(updates[0]!.data)).toEqual(["postmortemStatusId"]);
    expect(movedTo(updates[0]!)).toBe(NOT_NEEDED);
  });

  test("a move the server refuses is put back, with the reason", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "&fail=move");

    await rowStatus(page, "Payments webhook delays").click();
    await page.getByRole("menuitemradio", { name: "Completed" }).click();

    await expect(
      row(page, "Payments webhook delays").getByRole("alert"),
    ).toContainText("Could not change the postmortem's status.");
    await expect(rowStatus(page, "Payments webhook delays")).toHaveText(
      /Not Started/,
    );
    await expect(count(page, COMPLETED)).toHaveText("1");

    /*
     * The reason wraps inside its cell: on one line it pushed the column
     * ~200px wider, the rows under the sticky View.
     */
    const alertBox: { width: number } | null = await row(
      page,
      "Payments webhook delays",
    )
      .getByRole("alert")
      .boundingBox();

    expect(alertBox?.width || 0).toBeLessThanOrEqual(13 * 16 + 1);
    expect(await tableOverflow(page)).toBeLessThanOrEqual(0);
  });

  test("Change Postmortem Status moves the selected postmortems to one status, archived ones never offered", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "&custom=1");
    await expect(count(page, IN_REVIEW)).toHaveText("1");

    for (const title of [
      "Payments webhook delays",
      "Background jobs backlog",
    ]) {
      await row(page, title).locator('input[type="checkbox"]').first().check();
    }

    await page.getByText("Bulk Actions", { exact: true }).click();
    await page
      .getByRole("menu")
      .getByRole("menuitem", { name: "Change Postmortem Status" })
      .click();

    await expect(
      dialog(page).getByRole("heading", { name: "Change Postmortem Status" }),
    ).toBeVisible();

    await dialog(page).getByRole("combobox").click();
    // The dialog's dropdown, not the table's page-size picker under it.
    await expect(
      page.locator(".ou-select__menu").getByRole("option"),
    ).toHaveText([
      "Not Started",
      "Draft",
      "In Review",
      "Completed",
      "Not Needed",
    ]);

    await screenshot(page, "bulk-dialog", false);

    await page.getByRole("option", { name: "Not Needed", exact: true }).click();
    await dialog(page).getByTestId("modal-footer-submit-button").click();

    await expect(page.getByTestId("bulk-action-succeeded-count")).toBeVisible();

    const updates: Array<RecordedUpdate> = await updatesSent(page);

    expect(
      updates
        .map((update: RecordedUpdate): string => {
          return `${update.id}:${movedTo(update)}`;
        })
        .sort(),
    ).toEqual(
      [
        `${incidentId(2)}:${NOT_NEEDED}`,
        `${incidentId(6)}:${NOT_NEEDED}`,
      ].sort(),
    );

    await dialog(page).getByTestId("modal-footer-submit-button").click();

    await expect(count(page, NOT_NEEDED)).toHaveText("3");
    await expect(count(page, NOT_STARTED)).toHaveText("1");
  });

  test("a viewer reads where each postmortem stands, with nothing to move it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "&role=viewer");

    await expect(rowStatus(page, "Payments webhook delays")).toHaveText(
      /Not Started/,
    );
    await expect(
      page.getByRole("button", { name: /^Postmortem status:/ }),
    ).toHaveCount(0);
  });

  test("a project with no incidents yet: no tiles, and the list says what it will hold", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(`${PROJECT}/incidents/postmortems?page=list&empty=1`);

    await expect(page.getByText("No postmortems yet")).toBeVisible();
    await expect(
      page.getByText(
        "When an incident is declared, its postmortem shows up here.",
      ),
    ).toBeVisible();
    await expect(
      page.getByTestId("postmortem-status-summary-cards"),
    ).toHaveCount(0);

    await screenshot(page, "list-empty");
  });

  test("on a phone the tiles sit two to a line and nothing scrolls sideways", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${PROJECT}/incidents/postmortems?page=list`);
    await expect(count(page, NOT_STARTED)).toHaveText("3");

    const [first, second, third] = await boxesInOneFrame([
      tile(page, "Not Started"),
      tile(page, "Draft"),
      tile(page, "Completed"),
    ]);

    // Not Started and Draft share a line; Completed starts the next.
    expect(Math.abs((first?.y || 0) - (second?.y || 0))).toBeLessThan(2);
    expect((third?.y || 0) - (first?.y || 0)).toBeGreaterThan(20);

    /*
     * The name and the count say enough on a phone: four captions pushed
     * the list below the fold.
     */
    await expect(
      page.getByTestId(`postmortem-status-caption-${NOT_STARTED}`),
    ).toBeHidden();

    await expectNoSidewaysScroll(page);
    await screenshot(page, "list-phone");
  });

  test("on a tablet the tiles sit two to a line, each caption inside its tile", async ({
    page,
  }: {
    page: Page;
  }) => {
    // The side menu is open from md: four tiles in a row were ~105px each.
    await page.setViewportSize({ width: 768, height: 1000 });
    await openList(page);
    await expect(count(page, NOT_STARTED)).toHaveText("3");

    const [first, second, third] = await boxesInOneFrame([
      tile(page, "Not Started"),
      tile(page, "Draft"),
      tile(page, "Completed"),
    ]);

    expect(Math.abs((first?.y || 0) - (second?.y || 0))).toBeLessThan(2);
    expect((third?.y || 0) - (first?.y || 0)).toBeGreaterThan(20);

    // No caption runs past its tile, and each of the four is whole.
    const captions: Array<{ overflow: number; clipped: boolean }> =
      await page.evaluate((): Array<{ overflow: number; clipped: boolean }> => {
        return Array.from(
          document.querySelectorAll(
            '[data-testid^="postmortem-status-caption-"]',
          ),
        ).map((caption: Element): { overflow: number; clipped: boolean } => {
          const text: HTMLElement = caption.lastElementChild as HTMLElement;
          const tileBox: DOMRect = (
            caption.closest('[role="button"]') as HTMLElement
          ).getBoundingClientRect();

          return {
            overflow:
              caption.getBoundingClientRect().right - (tileBox.right - 20),
            clipped:
              text.scrollHeight > text.clientHeight + 1 ||
              text.scrollWidth > text.clientWidth + 1,
          };
        });
      });

    expect(captions).toHaveLength(4);
    for (const caption of captions) {
      expect(caption.overflow).toBeLessThanOrEqual(1);
      expect(caption.clipped).toBe(false);
    }

    await expectNoSidewaysScroll(page);
  });

  test("in dark mode", async ({ page }: { page: Page }) => {
    await openList(page, "&theme=dark&custom=1");
    await expect(count(page, IN_REVIEW)).toHaveText("1");

    await screenshot(page, "list-dark");
  });

  test("in German, the tiles and pills name the statuses as the Dashboard does", async ({
    page,
  }: {
    page: Page;
  }) => {
    // In the incidents' own year: a date of another year is wider by it.
    await page.clock.setFixedTime(new Date("2026-10-25T12:00:00.000Z"));
    await openList(page, "&lang=de");

    await expect(
      page.getByRole("heading", { name: "Postmortem-Analysen", exact: true }),
    ).toBeVisible();
    await expect(tile(page, "Nicht gestartet")).toBeVisible();
    await expect(rowStatus(page, "Payments webhook delays")).toHaveText(
      /Nicht gestartet/,
    );

    await expectNoSidewaysScroll(page);

    /*
     * The rows fit the card beside the side menu: with the time in Declared,
     * German ran 57px past it, the dates under the sticky View. A day, short
     * as every list's date is: its year only when it is not this year's
     * (TableDate).
     */
    expect(await tableOverflow(page)).toBeLessThanOrEqual(0);
    await expect(
      row(page, "Payments webhook delays").locator("td").nth(6),
    ).toHaveText(GERMAN_DECLARED_DAY);

    await screenshot(page, "list-german");
  });

  test("the title takes the room a fitting table has, not the incident's number", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page);

    expect(await tableOverflow(page)).toBeLessThanOrEqual(0);

    // "INC-101" needs ~60px; the titles need every pixel they can get.
    const incident: number = await columnWidth(page, "Incident");
    const title: number = await columnWidth(page, "Title");

    expect(incident).toBeLessThan(120);
    expect(title).toBeGreaterThan(incident * 2);

    // So a title of a few words keeps to one line at 1280px.
    const titleCell: { height: number } | null = await row(
      page,
      "Payments webhook delays",
    )
      .getByText("Payments webhook delays", { exact: true })
      .boundingBox();

    expect(titleCell?.height || 0).toBeLessThan(30);
  });
});

test.describe("an incident's Postmortem page", () => {
  async function openTab(page: Page, query: string): Promise<void> {
    await page.goto(`${PROJECT}/incidents/postmortems?page=tab${query}`);
    await expect(page.getByTestId("postmortem-summary")).toBeVisible();
  }

  // The live postmortem, loaded into the editor.
  function editor(page: Page): Locator {
    return page.getByTestId("collaborative-editor-content");
  }

  /*
   * Clicks a link in the postmortem from the middle of the page, so the card
   * that opens under it is in view. The card is placed where the link was at
   * the last render, so a click on one of its buttons that has to scroll the
   * page first is aimed where the button was, lands on the words under it,
   * and moves the caret out of the link.
   */
  async function clickLinkInView(link: Locator): Promise<void> {
    await link.evaluate((element: Element): void => {
      element.scrollIntoView({ block: "center" });
    });
    await link.click();
  }

  async function openWritten(page: Page, query: string = ""): Promise<void> {
    await openTab(page, `&incident=1${query}`);
    await expect(editor(page)).toContainText("ran out of disk space");
    await expect(page.getByTestId("document-save-status")).toHaveText(/Saved/);
  }

  async function serverMarkdown(page: Page): Promise<string> {
    return await page.evaluate((): string => {
      return (
        window as unknown as { __fixture: { markdown: () => string } }
      ).__fixture.markdown();
    });
  }

  test("a written postmortem, written together: where it stands, the facts, the document and its discussion", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);

    const summary: Locator = page.getByTestId("postmortem-summary");
    await expect(summary.getByTestId("postmortem-status-pill")).toHaveText(
      /Draft/,
    );
    await expect(summary).toContainText("Alice Smith");
    await expect(summary).toContainText("Database Team");

    // The facts, read off the incident: acknowledged 4 minutes in, resolved 23.
    const facts: Locator = page.getByTestId("postmortem-key-facts");
    await expect(facts.getByTestId("postmortem-fact-severity")).toContainText(
      "Critical",
    );
    await expect(
      facts.getByTestId("postmortem-fact-time-to-acknowledge"),
    ).toContainText("4 minutes");
    await expect(
      facts.getByTestId("postmortem-fact-time-to-resolve"),
    ).toContainText("23 minutes");

    // Ready to write, and nothing over it: no toolbar until words are selected.
    await expect(editor(page)).toHaveAttribute("contenteditable", "true");
    await expect(page.getByTestId("collaborative-editor-toolbar")).toHaveCount(
      0,
    );

    // The discussion beside it: the thread on words quotes them.
    const comments: Locator = page.getByTestId("postmortem-comments");
    await expect(comments).toContainText("2 open threads");
    await expect(
      comments.getByTestId("postmortem-comment-quote").first(),
    ).toHaveText("ran out of disk space");
    await expect(comments).toContainText(
      "Do we know why the 95% disk alert did not page anyone?",
    );

    // Its words are highlighted in the postmortem.
    await expect(
      editor(page).locator(
        '[data-comment-thread="e0000000-0000-4000-8000-000000000001"]',
      ),
    ).toHaveText("ran out of disk space");

    await expectNoSidewaysScroll(page);
    await screenshot(page, "tab-written");
  });

  test("someone else writing it shows as they type: their cursor in their colour, with their name", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page, "&collaborator=bob");

    // Bob is on the page.
    await expect(page.getByTestId("document-people")).toBeVisible();
    await expect(page.getByTestId("document-person")).toHaveCount(1);

    // What he types arrives as he types it, his cursor with it.
    await expect(editor(page)).toContainText(
      "The 95% disk alert went to a channel nobody watches any more.",
      { timeout: 20000 },
    );
    await expect(
      page
        .locator(".collaboration-carets__label, .collaboration-cursor__label")
        .first(),
    ).toHaveText("Bob Jones");

    // Kept by the server as he wrote it; nothing of it was the page's to send.
    expect(await serverMarkdown(page)).toContain(
      "The 95% disk alert went to a channel nobody watches any more.",
    );

    await screenshot(page, "tab-live-collaboration");
  });

  test("words selected and Comment pressed open a thread on them, beside the postmortem", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);

    // Select "Writes failed", as a person drags over it.
    await editor(page)
      .getByText(/Writes failed for 23 minutes/)
      .click();
    await page.evaluate((words: string): void => {
      const root: Element = document.querySelector(
        '[data-testid="collaborative-editor-content"]',
      )!;
      const walker: TreeWalker = document.createTreeWalker(
        root,
        NodeFilter.SHOW_TEXT,
      );

      for (
        let node: Node | null = walker.nextNode();
        node;
        node = walker.nextNode()
      ) {
        const at: number = (node.textContent || "").indexOf(words);

        if (at >= 0) {
          const range: Range = document.createRange();
          range.setStart(node, at);
          range.setEnd(node, at + words.length);
          window.getSelection()!.removeAllRanges();
          window.getSelection()!.addRange(range);
          return;
        }
      }
    }, "Writes failed");

    // Selected words bring the menu over them: their marks, a link, and Comment.
    const menu: Locator = page.getByTestId("collaborative-editor-toolbar");
    await expect(menu).toBeVisible();
    await expect(menu.getByRole("button", { name: "Bold" })).toBeVisible();
    await expect(menu.getByRole("button", { name: "Link" })).toBeVisible();
    await screenshot(page, "tab-selection-menu", false);

    await page.getByTestId("collaborative-editor-comment").click();

    const box: Locator = page.getByTestId("postmortem-comment-new-thread");
    await expect(box).toContainText("Writes failed");
    await box
      .getByTestId("postmortem-comment-new-text")
      .fill("How many writes? @Bob Jones can you pull the number?");
    await box.getByTestId("postmortem-comment-new-submit").click();

    const comments: Locator = page.getByTestId("postmortem-comments");
    await expect(comments).toContainText("3 open threads");
    await expect(comments).toContainText("How many writes?");

    // The words are marked with the new thread, for everyone.
    await expect
      .poll(async (): Promise<number> => {
        return await editor(page).locator("[data-comment-thread]").count();
      })
      .toBeGreaterThan(1);

    await screenshot(page, "tab-comment");
  });

  /*
   * Links in the postmortem (#13701). A click on a link puts the caret in
   * it, as in every editor, and nothing followed it for anyone who may write
   * the postmortem. Now the click also shows where it goes, on a card under
   * it, whose address opens it in a new tab; Ctrl+click (Cmd+click on a
   * Mac), a middle click and Alt+Enter open it at once. Someone who may only
   * read it opens it with a click, as any link on a page. Each opens it cut
   * loose from the postmortem (no window.opener), and none of it types
   * anything into the postmortem.
   */
  const RUNBOOK: string = "https://runbooks.acme.test/postgres-disk";

  // The runbook's site, stood in for by the browser: a page of its own.
  async function standInForTheRunbook(page: Page): Promise<void> {
    await page
      .context()
      .route("https://runbooks.acme.test/**", async (route: Route) => {
        await route.fulfill({
          status: 200,
          contentType: "text/html",
          body: "<!doctype html><title>Postgres disk runbook</title><p>Runbook</p>",
        });
      });
  }

  // The one tab an action opens, once its page is there; the postmortem's stays.
  async function opensOneTab(
    page: Page,
    action: () => Promise<void>,
  ): Promise<Page> {
    const postmortemUrl: string = page.url();
    const [opened] = await Promise.all([
      page.context().waitForEvent("page"),
      action(),
    ]);
    await opened.waitForLoadState("domcontentloaded");
    expect(page.context().pages()).toHaveLength(2);
    expect(page.url()).toBe(postmortemUrl);

    return opened;
  }

  async function expectTheRunbookCutLoose(opened: Page): Promise<void> {
    expect(opened.url()).toBe(RUNBOOK);
    // Nothing on the runbook's page can reach back into the postmortem.
    expect(
      await opened.evaluate((): boolean => {
        return window.opener === null;
      }),
    ).toBe(true);
    await opened.close();
  }

  test("a link in the postmortem: a click shows where it goes, and its address, Ctrl+click, a middle click or Alt+Enter opens it in a new tab", async ({
    page,
  }: {
    page: Page;
  }) => {
    await standInForTheRunbook(page);
    await openTab(page, "&incident=1&note=rich");
    await expect(editor(page)).toContainText("ran out of disk space");
    await expect(page.getByTestId("document-save-status")).toHaveText(/Saved/);
    const written: string = await serverMarkdown(page);

    const link: Locator = editor(page).locator("a", { hasText: "runbook" });
    const card: Locator = page.getByTestId("collaborative-editor-link-card");
    const address: Locator = page.getByTestId(
      "collaborative-editor-link-card-open",
    );

    // A click puts the caret in the link, and shows where it goes: nothing opens yet.
    await clickLinkInView(link);
    await expect(card).toBeVisible();
    await expect(address).toHaveText(RUNBOOK);
    await expect(address).toHaveAttribute("target", "_blank");
    await expect(card.getByRole("button", { name: "Edit Link" })).toBeVisible();
    await expect(
      card.getByRole("button", { name: "Remove Link" }),
    ).toBeVisible();
    expect(page.context().pages()).toHaveLength(1);

    // The card hangs under the link, from where it starts.
    const [linkBox, cardBox] = await boxesInOneFrame([link, card]);
    expect(cardBox!.y).toBeGreaterThanOrEqual(linkBox!.y + linkBox!.height);
    expect(cardBox!.y).toBeLessThan(linkBox!.y + linkBox!.height + 24);
    expect(Math.abs(cardBox!.x - linkBox!.x)).toBeLessThan(12);
    await screenshot(page, "tab-link-card", false);

    // Its address opens the link in a new tab, and the card stays.
    await expectTheRunbookCutLoose(
      await opensOneTab(page, async () => {
        await address.click();
      }),
    );
    await expect(card).toBeVisible();

    // Escape puts the card away, the caret still in the link.
    await page.keyboard.press("Escape");
    await expect(card).toHaveCount(0);

    // With the caret in other words, Ctrl+click opens the link at once, and the caret stays there.
    await editor(page).getByRole("heading", { name: "Root cause" }).click();
    await expect(card).toHaveCount(0);
    await expectTheRunbookCutLoose(
      await opensOneTab(page, async () => {
        await link.click({ modifiers: ["ControlOrMeta"] });
      }),
    );
    await expect(card).toHaveCount(0);
    await expect(page.getByTestId("collaborative-editor-toolbar")).toHaveCount(
      0,
    );

    // A middle click, as on any link.
    await expectTheRunbookCutLoose(
      await opensOneTab(page, async () => {
        await link.click({ button: "middle" });
      }),
    );
    await expect(card).toHaveCount(0);

    // Alt+Enter, with the caret in the link.
    await link.click();
    await expect(card).toBeVisible();
    await expectTheRunbookCutLoose(
      await opensOneTab(page, async () => {
        await page.keyboard.press("Alt+Enter");
      }),
    );

    // Nothing was typed into the postmortem on the way, and one tab opened each time.
    await expect(page.getByTestId("document-save-status")).toHaveText(/Saved/);
    expect(await serverMarkdown(page)).toBe(written);
    expect(page.context().pages()).toHaveLength(1);
  });

  test("a link in the postmortem: Edit Link sends it elsewhere, a bare domain made a web address, and Remove Link leaves its words", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=1&note=rich");
    await expect(editor(page)).toContainText("ran out of disk space");

    /*
     * The card slides in for 140ms, and its layer marks it entered when that
     * ends. A click made while it slides is retried as "not stable", and each
     * retry scrolls the button to another edge of the window: at the top, the
     * link goes under the page's header, and the card, drawn only while its
     * link can be seen, goes with it.
     */
    const card: Locator = page
      .locator('[data-layered-popover-entered="true"]')
      .getByTestId("collaborative-editor-link-card");

    await clickLinkInView(editor(page).locator("a", { hasText: "runbook" }));
    await card.getByRole("button", { name: "Edit Link" }).click();

    const field: Locator = page.getByTestId(
      "collaborative-editor-link-address",
    );
    await expect(field).toHaveValue(RUNBOOK);

    // javascript: is refused, with why under the field.
    await field.fill("javascript:alert(document.cookie)");
    await page.getByTestId("collaborative-editor-apply-link").click();
    await expect(
      page
        .getByTestId("collaborative-editor-selection-menu")
        .getByRole("alert"),
    ).toHaveText("Enter a valid URL.");
    await expect(field).toBeVisible();

    await field.fill("wiki.acme.test/postgres-disk");
    await field.press("Enter");

    await expect(
      editor(page).locator("a", { hasText: "runbook" }),
    ).toHaveAttribute("href", "https://wiki.acme.test/postgres-disk");
    await expect
      .poll(async (): Promise<string> => {
        return await serverMarkdown(page);
      })
      .toContain("[runbook](https://wiki.acme.test/postgres-disk)");

    // Remove Link: the words stay, as words.
    await editor(page).getByRole("heading", { name: "Root cause" }).click();
    await clickLinkInView(editor(page).locator("a", { hasText: "runbook" }));
    await card.getByRole("button", { name: "Remove Link" }).click();

    await expect(editor(page).locator("a", { hasText: "runbook" })).toHaveCount(
      0,
    );
    await expect(editor(page)).toContainText("The runbook has the steps");
    await expect
      .poll(async (): Promise<string> => {
        return await serverMarkdown(page);
      })
      .toContain("The runbook has the steps");
  });

  test("a viewer opens a link in the postmortem with a click, in a new tab, with no card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await standInForTheRunbook(page);
    await openTab(page, "&incident=1&note=rich&role=viewer");
    await expect(editor(page)).toContainText("ran out of disk space");
    await expect(editor(page)).toHaveAttribute("contenteditable", "false");

    await expectTheRunbookCutLoose(
      await opensOneTab(page, async () => {
        await editor(page).locator("a", { hasText: "runbook" }).click();
      }),
    );
    await expect(
      page.getByTestId("collaborative-editor-link-card"),
    ).toHaveCount(0);
  });

  test("@ in the postmortem lists the project's people; / lists the blocks, the incident's timeline first", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);

    await editor(page)
      .getByText(/Automate WAL archiving/)
      .click();
    await page.keyboard.press("End");
    await page.keyboard.type(" Owner: @Bo");

    const people: Locator = page.getByRole("listbox", {
      name: "People to mention",
    });
    await expect(people).toBeVisible();
    await expect(
      people.getByRole("option", { name: /Bob Jones/ }),
    ).toBeVisible();
    await screenshot(page, "tab-mention", false);

    await people.getByRole("option", { name: /Bob Jones/ }).click();
    await expect(
      editor(page).locator(".collaborative-editor-mention").first(),
    ).toContainText("Bob Jones");

    await page.keyboard.press("Enter");
    await page.keyboard.type("/");

    const blocks: Locator = page.getByRole("listbox", { name: "Blocks" });
    await expect(blocks).toBeVisible();
    await expect(blocks.getByRole("option").first()).toContainText(
      "Incident Timeline",
    );
    await screenshot(page, "tab-slash-menu", false);

    // The incident's timeline, as a table: its state changes and notes, oldest first.
    await page.keyboard.press("Enter");
    await expect(editor(page).locator("table")).toContainText(
      "Moved to Acknowledged",
    );
    await expect
      .poll(async (): Promise<string> => {
        return await serverMarkdown(page);
      })
      .toContain("Private note: Paged the database on-call");
  });

  test("Version History: every version, what changed since, and Restore", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);

    await page.getByRole("button", { name: "More postmortem options" }).click();
    await page.getByRole("menuitem", { name: "Version History" }).click();

    const history: Locator = page.getByTestId("postmortem-history");
    await expect(history.getByTestId("postmortem-version")).toHaveCount(3);
    await expect(
      history.getByTestId("postmortem-version").first(),
    ).toContainText("Shared with the customer");
    await expect(history.getByTestId("postmortem-version-counts")).toHaveText(
      "1 line added1 line removed",
    );
    await screenshot(page, "tab-history", false);

    await history.getByTestId("postmortem-version").nth(2).click();
    await history.getByRole("button", { name: "Restore This Version" }).click();

    await expect(history).toHaveCount(0);
    await expect
      .poll(async (): Promise<string> => {
        return await serverMarkdown(page);
      })
      .toBe("## Summary\n\nThe primary Postgres node ran out of disk space.");
    await expect(editor(page)).not.toContainText("Action items");
  });

  /*
   * "Add fullscreen mode to the postmortem editor" (#12705): Full Screen
   * puts the postmortem alone over the window - the same editor on the same
   * live postmortem, under a bar that keeps who is there, the saving, the
   * comments and the ⋯ - and Exit Full Screen or Esc puts it back.
   */
  function postmortemView(page: Page): Locator {
    return page.getByTestId("postmortem-view");
  }

  function fullScreenButton(page: Page): Locator {
    return page.getByRole("button", { name: "Full Screen", exact: true });
  }

  async function goFullScreen(page: Page): Promise<void> {
    await fullScreenButton(page).click();
    await expect(postmortemView(page)).toHaveAttribute(
      "data-full-screen",
      "true",
    );
    /*
     * The pointer off what the view drew where Full Screen was, so no
     * tooltip it brings up stands in the screenshots, or takes an Escape.
     */
    await page.mouse.move(1, (page.viewportSize()?.height || 900) - 1);
  }

  async function topOf(locator: Locator): Promise<number> {
    return await locator.evaluate((element: Element): number => {
      return element.getBoundingClientRect().top;
    });
  }

  // Lines under the action items, each a short paragraph of its own.
  async function writeLines(page: Page, count: number): Promise<void> {
    await editor(page)
      .getByText(/Automate WAL archiving/)
      .click();
    await page.keyboard.press("End");
    await page.keyboard.press("Enter");
    await page.keyboard.press("Enter");

    for (let line: number = 1; line <= count; line++) {
      await page.keyboard.insertText(`What we learned, line ${line}.`);
      await page.keyboard.press("Enter");
    }

    await expect(editor(page)).toContainText(`What we learned, line ${count}.`);
  }

  test("Full Screen: the postmortem alone over the window, written as before, and Esc puts it back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);

    const view: Locator = postmortemView(page);
    await expect(view).toHaveAttribute("data-full-screen", "false");
    await expect(fullScreenButton(page)).toBeVisible();

    // Where the card after the postmortem is on the page: it stays there, behind the view and after it.
    const cardAfterTop: () => Promise<number> = async (): Promise<number> => {
      return await page
        .getByTestId("postmortem-slot")
        .evaluate((slot: Element): number => {
          return slot.nextElementSibling!.getBoundingClientRect().top;
        });
    };
    const cardAfterAt: number = await cardAfterTop();

    await goFullScreen(page);
    expect(await cardAfterTop()).toBe(cardAfterAt);

    // Over the whole window, a region named for a screen reader.
    await expect(
      page.getByRole("region", { name: "Full-screen postmortem" }),
    ).toBeVisible();
    expect(await view.boundingBox()).toEqual({
      x: 0,
      y: 0,
      width: 1280,
      height: 900,
    });

    // Its bar names the incident, and keeps the saving, the comments and the ⋯.
    const bar: Locator = page.getByTestId("postmortem-full-screen-bar");
    await expect(
      bar.getByRole("heading", { name: "Postmortem" }),
    ).toBeVisible();
    await expect(bar.getByTestId("postmortem-full-screen-incident")).toHaveText(
      "INC-101 · Checkout API errors after Postgres disk filled up",
    );
    await expect(bar.getByTestId("document-save-status")).toHaveText(/Saved/);
    await expect(bar.getByTestId("postmortem-comments-toggle")).toBeVisible();
    await expect(
      bar.getByRole("button", { name: "More postmortem options" }),
    ).toBeVisible();
    await expect(
      bar.getByRole("button", { name: "Exit Full Screen" }),
    ).toHaveAttribute("aria-keyshortcuts", "Escape");
    await expect(page.getByTestId("postmortem-comments")).toBeVisible();

    // The page behind - its side menu among it - is covered, and out of reach.
    const behind: { menus: number; inertMenus: number; isViewInert: boolean } =
      await page.evaluate(
        (): { menus: number; inertMenus: number; isViewInert: boolean } => {
          const postmortem: Element = document.querySelector(
            '[data-testid="postmortem-view"]',
          )!;
          const menus: Array<Element> = Array.from(
            document.querySelectorAll("nav"),
          ).filter((menu: Element): boolean => {
            return !postmortem.contains(menu);
          });

          return {
            menus: menus.length,
            inertMenus: menus.filter((menu: Element): boolean => {
              return Boolean(menu.closest("[inert]"));
            }).length,
            isViewInert: Boolean(postmortem.closest("[inert]")),
          };
        },
      );
    expect(behind.menus).toBeGreaterThan(0);
    expect(behind.inertMenus).toBe(behind.menus);
    expect(behind.isViewInert).toBe(false);
    expect(
      await page.evaluate((): boolean => {
        return document
          .querySelector('[data-testid="postmortem-view"]')!
          .contains(document.elementFromPoint(120, 450));
      }),
    ).toBe(true);

    // The caret is in the postmortem: what is typed is written, for everyone.
    await expect(editor(page)).toBeFocused();
    await page.keyboard.press("Control+End");
    await page.keyboard.type(" Written full screen.");
    await expect
      .poll(async (): Promise<string> => {
        return await serverMarkdown(page);
      })
      .toContain("Written full screen.");
    await expect(bar.getByTestId("document-save-status")).toHaveText(/Saved/);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "tab-full-screen", false);

    /*
     * Esc, typed in the postmortem - where the editor marks every Escape as
     * its own: back on the page, the caret still where it was writing.
     */
    await page.keyboard.press("Escape");
    await expect(view).toHaveAttribute("data-full-screen", "false");
    await expect(bar).toHaveCount(0);
    await expect(editor(page)).toBeFocused();
    await expect(editor(page)).toContainText("Written full screen.");
    // Not scrolled full screen: the page just as it was left.
    expect(await cardAfterTop()).toBe(cardAfterAt);
    expect(
      await page.evaluate((): number => {
        return document.querySelectorAll("[inert]").length;
      }),
    ).toBe(0);

    // Exit Full Screen does the same, and the focus goes back to Full Screen.
    await goFullScreen(page);
    await page.getByRole("button", { name: "Exit Full Screen" }).click();
    await expect(view).toHaveAttribute("data-full-screen", "false");
    await expect(fullScreenButton(page)).toBeFocused();
  });

  test("full screen, one Esc does one thing: the / list closes, then the ⋯, then full screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);
    await goFullScreen(page);

    const view: Locator = postmortemView(page);
    await expect(editor(page)).toBeFocused();
    await page.keyboard.press("Control+End");
    await page.keyboard.press("Enter");
    await page.keyboard.type("/");

    const blocks: Locator = page.getByRole("listbox", { name: "Blocks" });
    await expect(blocks).toBeVisible();
    await screenshot(page, "tab-full-screen-slash-menu", false);

    await page.keyboard.press("Escape");
    await expect(blocks).toHaveCount(0);
    await expect(view).toHaveAttribute("data-full-screen", "true");
    await expect(editor(page)).toBeFocused();

    await page.getByRole("button", { name: "More postmortem options" }).click();
    await expect(
      page.getByRole("menuitem", { name: "Exit Full Screen" }),
    ).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menu")).toHaveCount(0);
    await expect(view).toHaveAttribute("data-full-screen", "true");

    await page.keyboard.press("Escape");
    await expect(view).toHaveAttribute("data-full-screen", "false");
    await expect(fullScreenButton(page)).toBeFocused();
  });

  /*
   * #13602: the "/" and "@" lists, and the menu over selected words, hang
   * from words of the postmortem. Scrolled out of sight - past the window's
   * edge, under the full-screen view's bar, under the app's sticky header -
   * the words take them with them, and bring them back as they were. Before,
   * a list stayed on the screen while any of it was in the window: over the
   * view's bar, over the header, over lines it had nothing to do with.
   */
  const BLOCK_MENU: string = "collaborative-editor-block-menu";
  const MENTION_MENU: string = "collaborative-editor-mention-menu";

  function blockList(page: Page): Locator {
    return page.getByRole("listbox", { name: "Blocks" });
  }

  // The list as it is on the page, drawn or hidden: a role query skips a hidden one.
  function blockListDrawnOrNot(page: Page): Locator {
    return page.getByRole("listbox", { name: "Blocks", includeHidden: true });
  }

  function pickedBlock(page: Page): Locator {
    return blockListDrawnOrNot(page).locator('[aria-selected="true"]');
  }

  function line(page: Page, number: number): Locator {
    return editor(page).getByText(`What we learned, line ${number}.`, {
      exact: true,
    });
  }

  /*
   * The pointer off where a list opens: a list picks what the pointer is
   * over, and a click leaves it on the line the list then opens under.
   */
  async function movePointerAway(page: Page): Promise<void> {
    await page.mouse.move(1, (page.viewportSize()?.height || 900) - 1);
  }

  // A "/" typed on a line of its own, after line `after` of those written.
  async function slashAfterLine(page: Page, after: number): Promise<void> {
    await line(page, after).click();
    await movePointerAway(page);
    await page.keyboard.press("End");
    await page.keyboard.press("Enter");
    await page.keyboard.type("/");
    await expect(blockList(page)).toBeVisible();
  }

  // Where the "/" or "@" a menu hangs from is on the window.
  async function caretTop(page: Page, menu: string): Promise<number> {
    return await page
      .getByTestId(`${menu}-caret`)
      .evaluate((caret: Element): number => {
        return caret.getBoundingClientRect().top;
      });
  }

  /*
   * Scrolls the page - or the box with the test id `scroller` - until the
   * "/" or "@" the menu hangs from is `top` px from the window's top, and
   * the menu has followed it.
   */
  async function scrollCaretTo(
    page: Page,
    menu: string,
    top: number,
    scroller: string | null = null,
  ): Promise<void> {
    await page.evaluate(
      (where: { menu: string; top: number; scroller: string | null }): void => {
        const caret: Element = document.querySelector(
          `[data-testid="${where.menu}-caret"]`,
        )!;
        const box: Element = where.scroller
          ? document.querySelector(`[data-testid="${where.scroller}"]`)!
          : document.scrollingElement || document.documentElement;

        box.scrollBy(0, caret.getBoundingClientRect().top - where.top);
      },
      { menu: menu, top: top, scroller: scroller },
    );
    await expect
      .poll(async (): Promise<number> => {
        return Math.abs((await caretTop(page, menu)) - top);
      })
      .toBeLessThanOrEqual(1);
  }

  /*
   * Whether `cover` (a bar or a header) is what is seen where the list -
   * drawn or not - stands over it. Fails first if they do not overlap, so
   * the check is never made where there is nothing to see.
   */
  async function isSeenOverList(
    page: Page,
    menu: string,
    cover: string,
  ): Promise<boolean> {
    return await page.evaluate(
      (where: { menu: string; cover: string }): boolean => {
        const list: Element = document.querySelector(
          `[data-testid="${where.menu}"] [role="listbox"]`,
        )!;
        const over: Element = document.querySelector(
          `[data-testid="${where.cover}"]`,
        )!;
        const listBox: DOMRect = list.getBoundingClientRect();
        const overBox: DOMRect = over.getBoundingClientRect();
        const top: number = Math.max(listBox.top, overBox.top);
        const bottom: number = Math.min(listBox.bottom, overBox.bottom);

        if (bottom - top < 4) {
          throw new Error(
            `The list (${listBox.top}..${listBox.bottom}) is not over ${where.cover} (${overBox.top}..${overBox.bottom})`,
          );
        }

        return over.contains(
          document.elementFromPoint(
            listBox.left + listBox.width / 2,
            (top + bottom) / 2,
          ),
        );
      },
      { menu: menu, cover: cover },
    );
  }

  test("the / list goes with its line as the page scrolls it out of sight, and comes back with it, its pick as it was (#13602)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);
    await writeLines(page, 60);
    await slashAfterLine(page, 30);
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowDown");
    await expect(pickedBlock(page)).toContainText("Heading 1");

    // Its "/" just past the window's top, the list under it still in the window: hidden, and still open.
    await scrollCaretTo(page, BLOCK_MENU, -30);
    await expect(blockList(page)).toBeHidden();
    await expect(blockListDrawnOrNot(page)).toHaveCount(1);
    await screenshot(page, "tab-slash-menu-scrolled-away", false);

    // Back in the window: drawn again, Heading 1 still picked.
    await scrollCaretTo(page, BLOCK_MENU, 400);
    await expect(blockList(page)).toBeVisible();
    await expect(pickedBlock(page)).toContainText("Heading 1");

    // Past the window's foot, the list turned up over it: hidden too.
    await scrollCaretTo(page, BLOCK_MENU, 905);
    await expect(blockList(page)).toBeHidden();

    // Back, Enter inserts the block picked.
    await scrollCaretTo(page, BLOCK_MENU, 300);
    await expect(blockList(page)).toBeVisible();
    await page.keyboard.press("Enter");
    await expect(blockListDrawnOrNot(page)).toHaveCount(0);
    await expect(editor(page).locator("h1")).toHaveCount(1);
  });

  test("full screen, the / list goes with its line up under the view's bar, and comes back with it (#13602)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);
    await writeLines(page, 60);
    await goFullScreen(page);
    await slashAfterLine(page, 30);

    const boxTop: number = await topOf(page.getByTestId("postmortem-scroller"));
    expect(boxTop).toBe(64);

    // Its "/" in the window, but scrolled up out of the view's box: under its bar.
    await scrollCaretTo(page, BLOCK_MENU, boxTop - 40, "postmortem-scroller");
    await expect(blockList(page)).toBeHidden();
    // Where the list would stand over the bar, the bar is what is seen.
    expect(
      await isSeenOverList(page, BLOCK_MENU, "postmortem-full-screen-bar"),
    ).toBe(true);
    await screenshot(page, "tab-full-screen-slash-menu-under-bar", false);

    await scrollCaretTo(page, BLOCK_MENU, 300, "postmortem-scroller");
    await expect(blockList(page)).toBeVisible();
    await screenshot(page, "tab-full-screen-slash-menu-back", false);

    // Under the bar again, Esc is the page's: full screen ends on the first press, the list with it.
    await scrollCaretTo(page, BLOCK_MENU, boxTop - 40, "postmortem-scroller");
    await expect(blockList(page)).toBeHidden();
    await page.keyboard.press("Escape");
    await expect(postmortemView(page)).toHaveAttribute(
      "data-full-screen",
      "false",
    );
    await expect(blockListDrawnOrNot(page)).toHaveCount(0);
    await expect(editor(page)).toBeFocused();
  });

  test("frame=app: the / list goes with its line under the app's sticky header, and a letter typed brings the line out from under it, the list with it (#13602)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page, "&frame=app");

    // The app's header and product bar, sticky over the page as it scrolls.
    const headerHeight: number = await page.evaluate((): number => {
      return parseFloat(
        getComputedStyle(document.documentElement).getPropertyValue(
          "--app-header-height",
        ),
      );
    });
    expect(headerHeight).toBeGreaterThanOrEqual(100);

    await writeLines(page, 60);
    await slashAfterLine(page, 30);

    // Its "/" in the window, but under the header.
    await scrollCaretTo(page, BLOCK_MENU, headerHeight - 50);
    await expect(blockList(page)).toBeHidden();
    // Where the list would stand over the product bar under the header, the bar is what is seen.
    expect(await isSeenOverList(page, BLOCK_MENU, "fixture-app-nav")).toBe(
      true,
    );
    await screenshot(page, "tab-app-header-slash-menu-under-header", false);

    // Typing brings the caret into view below the header, not under it.
    await page.keyboard.type("head");
    await expect(blockList(page)).toBeVisible();
    await expect(blockList(page).getByRole("option").first()).toContainText(
      "Heading 1",
    );

    const slashTop: number = await caretTop(page, BLOCK_MENU);
    expect(slashTop).toBeGreaterThanOrEqual(headerHeight);
    expect(slashTop).toBeLessThanOrEqual(headerHeight + 12);
    await screenshot(page, "tab-app-header-slash-menu-typed", false);

    // An arrow does too, and moves the pick.
    await scrollCaretTo(page, BLOCK_MENU, headerHeight - 50);
    await expect(blockList(page)).toBeHidden();
    await page.keyboard.press("ArrowDown");
    await expect(blockList(page)).toBeVisible();
    await expect(pickedBlock(page)).toContainText("Heading 2");
    expect(await caretTop(page, BLOCK_MENU)).toBeGreaterThanOrEqual(
      headerHeight,
    );
  });

  test("an arrow pressed in a / list whose line has scrolled out of sight brings the line back, and the next block is picked (#13602)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);
    await writeLines(page, 60);
    await slashAfterLine(page, 30);

    await scrollCaretTo(page, BLOCK_MENU, -300);
    await expect(blockList(page)).toBeHidden();

    await page.keyboard.press("ArrowDown");
    await expect(blockList(page)).toBeVisible();
    await expect(pickedBlock(page)).toContainText("Postmortem Sections");
    expect(await caretTop(page, BLOCK_MENU)).toBeGreaterThanOrEqual(0);

    // Up, from below the window's foot, the same.
    await scrollCaretTo(page, BLOCK_MENU, 1000);
    await expect(blockList(page)).toBeHidden();

    await page.keyboard.press("ArrowUp");
    await expect(blockList(page)).toBeVisible();
    await expect(pickedBlock(page)).toContainText("Incident Timeline");
    expect(await caretTop(page, BLOCK_MENU)).toBeLessThan(900);
  });

  test("the @ list goes with its line too, and comes back with it to name the one picked (#13602)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);
    await writeLines(page, 60);
    await line(page, 30).click();
    await movePointerAway(page);
    await page.keyboard.press("End");
    await page.keyboard.type(" Owner: @Bob");

    const people: Locator = page.getByRole("listbox", {
      name: "People to mention",
    });
    const bobPicked: Locator = people.getByRole("option", {
      name: /Bob Jones/,
      selected: true,
    });

    // The fixture lists everyone, Alice Smith first: Bob Jones is picked with the arrow.
    await expect(
      people.getByRole("option", { name: /Bob Jones/ }),
    ).toBeVisible();
    await page.keyboard.press("ArrowDown");
    await expect(bobPicked).toBeVisible();

    await scrollCaretTo(page, MENTION_MENU, -30);
    await expect(people).toBeHidden();

    await scrollCaretTo(page, MENTION_MENU, 400);
    await expect(people).toBeVisible();
    await expect(bobPicked).toBeVisible();

    await page.keyboard.press("Enter");
    await expect(
      editor(page).locator(".collaborative-editor-mention").first(),
    ).toContainText("Bob Jones");
  });

  test("full screen, the menu over selected words goes with them under the view's bar, and Esc then leaves full screen at once (#13602)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);
    await writeLines(page, 60);
    await goFullScreen(page);

    const toolbar: Locator = page.getByTestId("collaborative-editor-toolbar");
    const scroller: Locator = page.getByTestId("postmortem-scroller");

    // Line 30 selected, from its end back to its start.
    await line(page, 30).click();
    await page.keyboard.press("End");
    await page.keyboard.press("Shift+Home");
    await expect(toolbar).toBeVisible();

    // Scrolls the view's box until line 30 is `top` px from the window's top.
    const scrollLineTo: (top: number) => Promise<void> = async (
      top: number,
    ): Promise<void> => {
      const by: number = (await topOf(line(page, 30))) - top;
      await scroller.evaluate((box: Element, by: number): void => {
        box.scrollBy(0, by);
      }, by);
      await expect
        .poll(async (): Promise<number> => {
          return Math.abs((await topOf(line(page, 30))) - top);
        })
        .toBeLessThanOrEqual(1);
    };

    // Under the bar: gone with its words, which stay selected.
    await scrollLineTo(24);
    await expect(toolbar).toHaveCount(0);
    expect(
      await page.evaluate((): string => {
        return window.getSelection()!.toString();
      }),
    ).toBe("What we learned, line 30.");

    // Back with them.
    await scrollLineTo(300);
    await expect(toolbar).toBeVisible();

    // Under the bar again, Esc is the page's: full screen ends on the first press.
    await scrollLineTo(24);
    await expect(toolbar).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect(postmortemView(page)).toHaveAttribute(
      "data-full-screen",
      "false",
    );
  });

  test("full screen, the comments stay beside the postmortem as it scrolls", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);
    await writeLines(page, 60);
    await goFullScreen(page);

    const comments: Locator = page.locator("#postmortem-comments");
    const postmortem: Locator = page.getByTestId("postmortem-document");
    const [postmortemBox, commentsBox] = await boxesInOneFrame([
      postmortem,
      comments,
    ]);
    expect(commentsBox!.x).toBeGreaterThan(
      postmortemBox!.x + postmortemBox!.width,
    );

    await page
      .getByTestId("postmortem-scroller")
      .evaluate((scroller: Element): void => {
        scroller.scrollTop = scroller.scrollHeight;
      });

    // The postmortem has scrolled well up; the comments are held 24px under the 64px bar.
    expect(await topOf(postmortem)).toBeLessThan(-500);
    await expect
      .poll(async (): Promise<number> => {
        return Math.round(await topOf(comments));
      })
      .toBe(88);
    await expect(
      page.getByTestId("postmortem-comment-quote").first(),
    ).toBeVisible();
    await screenshot(page, "tab-full-screen-scrolled", false);
  });

  /*
   * #13590: pressing a thread beside the postmortem took the postmortem to
   * its words only on the page - full screen, the thread brought itself into
   * view as well, in the same view, and that second smooth scroll stopped
   * the first: the postmortem did not move. And a second press on the quote
   * let the words go instead of showing them again.
   */
  test("full screen, pressing a thread brings its words into view and lights them up, every time; a press elsewhere lets it go", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);
    await writeLines(page, 60);
    await goFullScreen(page);

    const scroller: Locator = page.getByTestId("postmortem-scroller");
    const thread: Locator = page.locator(
      '[data-testid="postmortem-comment-thread"][data-thread-id="e0000000-0000-4000-8000-000000000001"]',
    );
    const words: Locator = editor(page)
      .locator('[data-comment-thread="e0000000-0000-4000-8000-000000000001"]')
      .first();

    // Whether the words are wholly in the view the postmortem scrolls in.
    const areWordsInView: () => Promise<boolean> =
      async (): Promise<boolean> => {
        return await words.evaluate((element: Element): boolean => {
          const view: DOMRect = document
            .querySelector('[data-testid="postmortem-scroller"]')!
            .getBoundingClientRect();
          const box: DOMRect = element.getBoundingClientRect();

          return box.top >= view.top && box.bottom <= view.bottom;
        });
      };

    const readToTheEnd: () => Promise<void> = async (): Promise<void> => {
      await scroller.evaluate((element: Element): void => {
        element.scrollTop = element.scrollHeight;
      });
      await expect.poll(areWordsInView).toBe(false);
    };

    // Read to the end: the words, near the top, are out of view; their thread is beside the end.
    await readToTheEnd();
    await expect(thread).toBeInViewport();

    // Pressed on what it says - not its quote, nor a button.
    await thread
      .getByText("Do we know why the 95% disk alert did not page anyone?")
      .click();

    // Lit up as they come...
    expect(
      await words.evaluate((element: Element): number => {
        return element.getAnimations().length;
      }),
    ).toBe(1);
    await expect(thread).toHaveAttribute("data-active", "true");
    // ...into view, the thread still beside them.
    await expect.poll(areWordsInView).toBe(true);
    await expect(thread).toBeInViewport();
    await screenshot(page, "tab-full-screen-thread-words-shown", false);

    // Away again, and its quote pressed while it is the open one: the words come back.
    await readToTheEnd();
    await thread.getByTestId("postmortem-comment-quote").click();

    await expect.poll(areWordsInView).toBe(true);
    await expect(thread).toHaveAttribute("data-active", "true");

    // A press elsewhere in the postmortem lets the thread go.
    await editor(page)
      .getByText("Alert at 80% disk usage instead of 95%.")
      .click();

    await expect(thread).toHaveAttribute("data-active", "false");
  });

  test("Resolve and the ⋯ beside it look alike and answer the pointer alike: bare icons, washed grey under it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);

    const thread: Locator = page.locator(
      '[data-testid="postmortem-comment-thread"][data-thread-id="e0000000-0000-4000-8000-000000000001"]',
    );
    const resolve: Locator = thread.getByTestId("postmortem-comment-resolve");
    const more: Locator = thread
      .getByRole("button", { name: "More actions" })
      .first();

    const fillOf: (locator: Locator) => Promise<string> = async (
      locator: Locator,
    ): Promise<string> => {
      return await locator.evaluate((element: Element): string => {
        return window.getComputedStyle(element).backgroundColor;
      });
    };

    await expect(resolve).toHaveAccessibleName("Resolve");
    // At rest, nothing behind either icon.
    expect(await fillOf(resolve)).toBe("rgba(0, 0, 0, 0)");
    expect(await fillOf(more)).toBe("rgba(0, 0, 0, 0)");

    // Under the pointer, the same grey wash.
    await resolve.hover();
    await expect
      .poll(async (): Promise<string> => {
        return await fillOf(resolve);
      })
      .toBe("rgb(243, 244, 246)");

    await more.hover();
    await expect
      .poll(async (): Promise<string> => {
        return await fillOf(more);
      })
      .toBe("rgb(243, 244, 246)");

    // The same box, so the two sit level: read in one frame.
    const [resolveBox, moreBox] = await boxesInOneFrame([resolve, more]);

    expect(resolveBox!.width).toBe(moreBox!.width);
    expect(resolveBox!.height).toBe(moreBox!.height);
  });

  test("the words being read stay where they were on the screen, going in and coming out", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);
    await writeLines(page, 60);

    /*
     * The fixture's Tailwind writes a class's rule only once the page first
     * draws it, where the Dashboard's build ships every rule: in and out
     * once first, so the view scrolls from the moment it is drawn, as it
     * does in the Dashboard.
     */
    await goFullScreen(page);
    await page.getByRole("button", { name: "Exit Full Screen" }).click();
    await expect(postmortemView(page)).toHaveAttribute(
      "data-full-screen",
      "false",
    );

    // Read down to line 30, 300px down the window.
    const line30: Locator = editor(page).getByText("What we learned, line 30.");
    await line30.evaluate((element: Element): void => {
      window.scrollBy(0, element.getBoundingClientRect().top - 300);
    });
    expect(Math.abs((await topOf(line30)) - 300)).toBeLessThan(2);

    // Full Screen, from the keyboard where it was left: nothing scrolls it into view first.
    await fullScreenButton(page).evaluate((button: HTMLElement): void => {
      button.focus({ preventScroll: true });
    });
    await page.keyboard.press("Enter");
    await expect(postmortemView(page)).toHaveAttribute(
      "data-full-screen",
      "true",
    );
    expect(Math.abs((await topOf(line30)) - 300)).toBeLessThan(2);

    // Read on to line 50, 400px down; Esc.
    const line50: Locator = editor(page).getByText("What we learned, line 50.");
    await page
      .getByTestId("postmortem-scroller")
      .evaluate((scroller: Element): void => {
        const line: Element = Array.from(
          scroller.querySelectorAll(".collaborative-editor-content > p"),
        ).find((paragraph: Element): boolean => {
          return paragraph.textContent === "What we learned, line 50.";
        })!;

        scroller.scrollTop += line.getBoundingClientRect().top - 400;
      });
    expect(Math.abs((await topOf(line50)) - 400)).toBeLessThan(2);

    await page.keyboard.press("Escape");
    await expect(postmortemView(page)).toHaveAttribute(
      "data-full-screen",
      "false",
    );
    expect(Math.abs((await topOf(line50)) - 400)).toBeLessThan(2);
  });

  test("a viewer reads it full screen too: the focus on the postmortem, and back on Full Screen after Esc", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=1&role=viewer");
    await expect(editor(page)).toContainText("ran out of disk space");

    await goFullScreen(page);

    const region: Locator = page.getByRole("region", {
      name: "Full-screen postmortem",
    });
    await expect(region).toBeFocused();
    await expect(editor(page)).toHaveAttribute("contenteditable", "false");
    await expect(
      page
        .getByTestId("postmortem-full-screen-bar")
        .getByTestId("document-save-status"),
    ).toHaveText(/View only/);

    await page.keyboard.press("Escape");
    await expect(postmortemView(page)).toHaveAttribute(
      "data-full-screen",
      "false",
    );
    await expect(fullScreenButton(page)).toBeFocused();
  });

  test("full screen on a phone: the bar fits, Exit Full Screen by its icon, and nothing scrolls sideways", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openWritten(page);
    await goFullScreen(page);

    expect(await postmortemView(page).boundingBox()).toEqual({
      x: 0,
      y: 0,
      width: 390,
      height: 844,
    });

    // The bar across the phone; Exit Full Screen, read out by its name, a square round its icon.
    const bar: Locator = page.getByTestId("postmortem-full-screen-bar");
    const exit: Locator = bar.getByRole("button", { name: "Exit Full Screen" });
    const [barBox, exitBox] = await boxesInOneFrame([bar, exit]);
    expect(barBox!.x).toBe(0);
    expect(barBox!.width).toBe(390);
    expect(exitBox!.x + exitBox!.width).toBeLessThanOrEqual(390);
    expect(Math.abs(exitBox!.width - exitBox!.height)).toBeLessThan(2);

    expect(
      await page
        .getByTestId("postmortem-scroller")
        .evaluate((scroller: Element): boolean => {
          return scroller.scrollWidth <= scroller.clientWidth;
        }),
    ).toBe(true);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "tab-full-screen-phone", false);

    await exit.click();
    await expect(postmortemView(page)).toHaveAttribute(
      "data-full-screen",
      "false",
    );
  });

  test("full screen in dark mode", async ({ page }: { page: Page }) => {
    await openWritten(page, "&theme=dark");
    await goFullScreen(page);

    const looks: { view: string; bar: string } = await page.evaluate(
      (): { view: string; bar: string } => {
        return {
          view: window.getComputedStyle(
            document.querySelector('[data-testid="postmortem-view"]')!,
          ).backgroundColor,
          bar: window.getComputedStyle(
            document.querySelector(
              '[data-testid="postmortem-full-screen-bar"]',
            )!,
          ).backgroundColor,
        };
      },
    );
    expect(looks.view).not.toBe("rgb(248, 249, 251)");
    expect(looks.bar).not.toBe("rgb(255, 255, 255)");
    await screenshot(page, "tab-full-screen-dark", false);
  });

  /*
   * Print or Save as PDF (#13585): the browser's print dialog, which prints
   * the postmortem alone. No dialog opens in a test: the page's
   * window.print says beforeprint, as the browser does as its dialog opens,
   * and closeThePrintDialog says afterprint, as it does once the dialog is
   * closed. In between the page is drawn for paper - an A4 sheet's width,
   * print media - and savePdf saves it as the dialog's Save as PDF does.
   */
  function printout(page: Page): Locator {
    return page.getByTestId("postmortem-printout");
  }

  interface PictureAtPrint {
    alt: string;
    isDrawn: boolean;
    width: number;
  }

  async function catchThePrintDialog(page: Page): Promise<void> {
    await page.evaluate((): void => {
      const shown: Window & {
        printDialogsOpened?: number;
        printDialogOpenedAt?: number;
        picturesAtPrint?: Array<PictureAtPrint>;
      } = window;

      shown.printDialogsOpened = 0;
      window.print = (): void => {
        shown.printDialogsOpened = (shown.printDialogsOpened || 0) + 1;
        shown.printDialogOpenedAt = performance.now();
        window.dispatchEvent(new Event("beforeprint"));
        // The printout's pictures as the dialog draws its sheets.
        shown.picturesAtPrint = Array.from(
          document.querySelectorAll<HTMLImageElement>(
            '[data-testid="postmortem-printout"] img',
          ),
        ).map((picture: HTMLImageElement): PictureAtPrint => {
          return {
            alt: picture.alt,
            isDrawn: picture.complete && picture.naturalWidth > 0,
            width: picture.naturalWidth,
          };
        });
      };
    });
  }

  async function picturesAtPrint(page: Page): Promise<Array<PictureAtPrint>> {
    return await page.evaluate((): Array<PictureAtPrint> => {
      return (
        (window as Window & { picturesAtPrint?: Array<PictureAtPrint> })
          .picturesAtPrint || []
      );
    });
  }

  /*
   * The rich postmortem's picture, held on its way until the test lets it
   * come: by the fixture's server, which says why.
   */
  async function holdThePicture(page: Page): Promise<() => Promise<void>> {
    const name: string = randomUUID();

    await page
      .context()
      .addCookies([
        { name: "held-picture", value: name, domain: "127.0.0.1", path: "/" },
      ]);

    return async (): Promise<void> => {
      await page.request.get(`/pictures/let-come?name=${name}`);
    };
  }

  const DISK_USAGE: string = "Disk usage on the primary, 08:00 to 10:00 UTC";

  async function printDialogsOpened(page: Page): Promise<number> {
    return await page.evaluate((): number => {
      return (
        (window as Window & { printDialogsOpened?: number })
          .printDialogsOpened || 0
      );
    });
  }

  /*
   * The page's own clock, and when the dialog opened by it: a wait read on it
   * leaves out the test's own round trips and polls.
   */
  async function pageClock(page: Page): Promise<number> {
    return await page.evaluate((): number => {
      return performance.now();
    });
  }

  async function printDialogOpenedAt(page: Page): Promise<number> {
    return await page.evaluate((): number => {
      return (
        (window as Window & { printDialogOpenedAt?: number })
          .printDialogOpenedAt ?? Number.NaN
      );
    });
  }

  // The browser's own Print (Ctrl+P, ⌘P on a Mac): its dialog says beforeprint as it opens.
  async function pressTheBrowsersPrint(page: Page): Promise<void> {
    await page.evaluate((): void => {
      window.dispatchEvent(new Event("beforeprint"));
    });
  }

  async function drawForPaper(page: Page): Promise<void> {
    // An A4 sheet's width inside its margins (210mm less 16mm a side), at 96 dots an inch.
    await page.setViewportSize({ width: 673, height: 952 });
    await page.emulateMedia({ media: "print" });
  }

  async function closeThePrintDialog(page: Page): Promise<void> {
    await page.evaluate((): void => {
      window.dispatchEvent(new Event("afterprint"));
    });
    await page.emulateMedia({ media: "screen" });
  }

  // What a sheet shows of the page: the body's own children that are drawn.
  async function onPaper(page: Page): Promise<Array<string>> {
    return await page.evaluate((): Array<string> => {
      return Array.from(document.body.children)
        .filter((child: Element): boolean => {
          return window.getComputedStyle(child).display !== "none";
        })
        .map((child: Element): string => {
          return (
            child.getAttribute("data-testid") || child.tagName.toLowerCase()
          );
        });
    });
  }

  // Saved as the print dialog's Save as PDF saves it, beside the screenshots.
  async function savePdf(page: Page, name: string): Promise<void> {
    await fs.mkdir(SCREENSHOTS, { recursive: true });

    const pdf: Buffer = await page.pdf({
      path: path.join(SCREENSHOTS, `${name}.pdf`),
      format: "A4",
      preferCSSPageSize: true,
      printBackground: true,
    });

    expect(pdf.subarray(0, 5).toString("latin1")).toBe("%PDF-");
  }

  test("Print or Save as PDF: the postmortem alone on paper, named after its incident - its facts, then what it says, without its comments - and the page as it was after", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page);

    const pageTitle: string = await page.title();

    await catchThePrintDialog(page);
    await page.getByRole("button", { name: "More postmortem options" }).click();

    const item: Locator = page.getByRole("menuitem", {
      name: "Print or Save as PDF",
    });

    // Right after Download Markdown, and as tall as it: its words on one line.
    const items: Array<string> = await page
      .getByRole("menuitem")
      .allTextContents();
    expect(items.indexOf("Print or Save as PDF")).toBe(
      items.indexOf("Download Markdown") + 1,
    );
    const [printBox, downloadBox] = await boxesInOneFrame([
      item,
      page.getByRole("menuitem", { name: "Download Markdown" }),
    ]);
    expect(printBox!.height).toBe(downloadBox!.height);
    await screenshot(page, "tab-print-menu", false);

    // Nothing is printed until it prints.
    await expect(printout(page)).toHaveCount(0);
    await item.click();
    expect(await printDialogsOpened(page)).toBe(1);

    // Behind the dialog the screen is as it was: the printout is never drawn on it.
    await expect(printout(page)).toHaveCount(1);
    await expect(printout(page)).toBeHidden();
    await expect(editor(page)).toBeVisible();

    // On paper, the postmortem alone, the page named after it: the name a PDF it saves takes.
    await drawForPaper(page);
    expect(await onPaper(page)).toEqual(["postmortem-printout"]);
    await expect(page).toHaveTitle(
      "Postmortem · INC-101 · Checkout API errors after Postgres disk filled up",
    );
    await expect(
      printout(page).locator(".postmortem-printout-eyebrow"),
    ).toHaveText("Postmortem · INC-101");
    await expect(printout(page).getByRole("heading", { level: 1 })).toHaveText(
      "Checkout API errors after Postgres disk filled up",
    );

    // The facts on the card, read off the incident.
    const facts: Locator = printout(page).locator("[data-fact]");
    await expect(facts.locator("dt")).toHaveText([
      "Severity",
      "Started",
      "Time to acknowledge",
      "Time to resolve",
    ]);
    await expect(facts.locator("dd").nth(0)).toHaveText("Critical");
    await expect(facts.locator("dd").nth(2)).toHaveText("4 minutes");
    await expect(facts.locator("dd").nth(3)).toHaveText("23 minutes");

    // Then what it says, the words a thread is on as plain as the rest: no comments on paper.
    const body: Locator = printout(page).locator(".postmortem-printout-body");
    await expect(body.locator("h2")).toHaveText(["Summary", "Action items"]);
    await expect(body.locator(":scope > p")).toHaveText(
      "The primary Postgres node ran out of disk space at 09:12 UTC. Writes failed for 23 minutes, and the checkout API returned errors to about 4% of customers.",
    );
    await expect(body.locator("ol > li")).toHaveText([
      "Alert at 80% disk usage instead of 95%.",
      "Automate WAL archiving to object storage.",
    ]);
    await expect(
      printout(page).locator(
        "[data-comment-thread], button, input, [contenteditable]",
      ),
    ).toHaveCount(0);
    await expect(printout(page)).not.toContainText("Do we know why");

    await screenshot(page, "tab-print");
    await savePdf(page, "tab-print");

    // The dialog closed, printed or not: the page as it was.
    await closeThePrintDialog(page);
    await expect(printout(page)).toHaveCount(0);
    await expect(page).toHaveTitle(pageTitle);
    await expect(page.locator("html")).not.toHaveClass(/postmortem-printing/);
    await expect(editor(page)).toBeVisible();
    await expect(editor(page)).toHaveAttribute("contenteditable", "true");
  });

  test("the browser's own Print (Ctrl+P) prints it too, as it reads now - full screen and in dark mode, as dark words on white paper", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openWritten(page, "&theme=dark");

    // Words just written, a person mentioned in them: printed before they are saved.
    await editor(page)
      .getByText(/Automate WAL archiving/)
      .click();
    await page.keyboard.press("End");
    await page.keyboard.type(" Owner: @Bo");
    await page
      .getByRole("listbox", { name: "People to mention" })
      .getByRole("option", { name: /Bob Jones/ })
      .click();
    await expect(
      editor(page).locator(".collaborative-editor-mention"),
    ).toContainText("Bob Jones");
    await goFullScreen(page);

    await pressTheBrowsersPrint(page);
    await drawForPaper(page);
    expect(await onPaper(page)).toEqual(["postmortem-printout"]);

    const body: Locator = printout(page).locator(".postmortem-printout-body");
    await expect(body.locator("ol > li").last()).toHaveText(
      "Automate WAL archiving to object storage. Owner: @Bob Jones",
    );
    await expect(body.locator(".postmortem-printout-mention")).toHaveText(
      "@Bob Jones",
    );

    /*
     * White paper whatever the page's theme, and the printout from the
     * sheet's top edge: not the page held still behind full screen.
     */
    const looks: {
      paper: string;
      scheme: string;
      title: string;
      words: string;
      top: number;
      left: number;
    } = await page.evaluate(
      (): {
        paper: string;
        scheme: string;
        title: string;
        words: string;
        top: number;
        left: number;
      } => {
        const shown: Element = document.querySelector(
          '[data-testid="postmortem-printout"]',
        )!;
        const box: DOMRect = shown.getBoundingClientRect();

        return {
          paper: window.getComputedStyle(document.body).backgroundColor,
          scheme: window.getComputedStyle(document.documentElement).colorScheme,
          title: window.getComputedStyle(shown.querySelector("h1")!).color,
          words: window.getComputedStyle(
            shown.querySelector(".postmortem-printout-body p")!,
          ).color,
          top: box.top + window.scrollY,
          left: box.left + window.scrollX,
        };
      },
    );
    expect(looks).toEqual({
      paper: "rgb(255, 255, 255)",
      scheme: "light",
      title: "rgb(17, 24, 39)",
      words: "rgb(31, 41, 55)",
      top: 0,
      left: 0,
    });

    await screenshot(page, "tab-print-dark");
    await savePdf(page, "tab-print-dark");

    // The dialog closed: still full screen, the words just written still there.
    await closeThePrintDialog(page);
    await expect(printout(page)).toHaveCount(0);
    await expect(postmortemView(page)).toHaveAttribute(
      "data-full-screen",
      "true",
    );
    await expect(
      editor(page).locator(".collaborative-editor-mention"),
    ).toContainText("Bob Jones");
  });

  test("every kind of block prints as it reads: a table, tasks ticked or not, code, a quote, a picture, a link and bold words", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=1&note=rich");
    await expect(editor(page)).toContainText("ran out of disk space");

    await pressTheBrowsersPrint(page);
    await drawForPaper(page);

    const body: Locator = printout(page).locator(".postmortem-printout-body");
    await expect(body.locator("h2")).toHaveText([
      "Summary",
      "Timeline",
      "Root cause",
      "Action items",
    ]);
    await expect(body.locator("strong")).toHaveText("4% of customers");
    await expect(body.getByRole("link", { name: "runbook" })).toHaveAttribute(
      "href",
      "https://runbooks.acme.test/postgres-disk",
    );

    const table: Locator = body.locator("table");
    await expect(table.locator("thead th")).toHaveText([
      "Time (UTC)",
      "What happened",
    ]);
    await expect(table.locator("tbody tr")).toHaveCount(3);
    await expect(table.locator("tbody tr").first().locator("td")).toHaveText([
      "09:12",
      "The primary's disk filled up, and writes failed.",
    ]);
    await expect(body.locator("pre code")).toContainText(
      "LOG:  archive command failed with exit code 1",
    );
    await expect(body.locator("blockquote")).toHaveText(
      "The 95% disk alert went to a channel nobody watches at night.",
    );
    await expect(body.getByRole("img", { name: DISK_USAGE })).toHaveAttribute(
      "src",
      "/pictures/disk-usage.svg",
    );
    await expect
      .poll(async (): Promise<number> => {
        return await body
          .getByRole("img", { name: DISK_USAGE })
          .evaluate((picture: HTMLImageElement): number => {
            return picture.naturalWidth;
          });
      })
      .toBe(640);

    // The tasks, each ticked or not; the one done is struck through.
    const tasks: Locator = body.locator(".postmortem-printout-task");
    await expect(tasks).toHaveText([
      "✓Alert at 80% disk usage instead of 95%.",
      "Automate WAL archiving to object storage.",
      "Page the on-call engineer, not a channel, for disk alerts.",
    ]);
    expect(
      await tasks.evaluateAll(
        (
          shown: Array<Element>,
        ): Array<{ checked: string | null; box: string; line: string }> => {
          return shown.map(
            (
              task: Element,
            ): { checked: string | null; box: string; line: string } => {
              return {
                checked: task.getAttribute("data-checked"),
                box: window.getComputedStyle(
                  task.querySelector(".postmortem-printout-box")!,
                ).backgroundColor,
                line: window.getComputedStyle(task.querySelector("div")!)
                  .textDecorationLine,
              };
            },
          );
        },
      ),
    ).toEqual([
      { checked: "true", box: "rgb(79, 70, 229)", line: "line-through" },
      { checked: "false", box: "rgba(0, 0, 0, 0)", line: "none" },
      { checked: "false", box: "rgba(0, 0, 0, 0)", line: "none" },
    ]);

    // Everything inside the sheet: the long line of code wraps, the table fits.
    expect(
      await printout(page).evaluate((shown: Element): Array<string> => {
        const edge: number = shown.getBoundingClientRect().right;

        return Array.from(shown.querySelectorAll("*"))
          .filter((inside: Element): boolean => {
            return inside.getBoundingClientRect().right > edge + 0.5;
          })
          .map((inside: Element): string => {
            return inside.tagName.toLowerCase();
          });
      }),
    ).toEqual([]);

    await screenshot(page, "tab-print-every-block");
    await savePdf(page, "tab-print-every-block");
  });

  test("Print or Save as PDF waits for the postmortem's pictures, so none prints blank", async ({
    page,
  }: {
    page: Page;
  }) => {
    const letThePictureCome: () => Promise<void> = await holdThePicture(page);

    await openTab(page, "&incident=1&note=rich");
    await expect(editor(page)).toContainText("ran out of disk space");
    await catchThePrintDialog(page);
    await page.getByRole("button", { name: "More postmortem options" }).click();
    await page.getByRole("menuitem", { name: "Print or Save as PDF" }).click();

    // Its picture is on its way: the dialog waits for it.
    expect(await printDialogsOpened(page)).toBe(0);

    await letThePictureCome();

    await expect
      .poll(async (): Promise<number> => {
        return await printDialogsOpened(page);
      })
      .toBe(1);
    // Drawn the moment the printout went in.
    expect(await picturesAtPrint(page)).toEqual([
      { alt: DISK_USAGE, isDrawn: true, width: 640 },
    ]);
  });

  test("a picture that never comes holds the dialog three seconds at most", async ({
    page,
  }: {
    page: Page;
  }) => {
    const letThePictureCome: () => Promise<void> = await holdThePicture(page);

    await openTab(page, "&incident=1&note=rich");
    await expect(editor(page)).toContainText("ran out of disk space");
    await catchThePrintDialog(page);
    await page.getByRole("button", { name: "More postmortem options" }).click();

    const pressedAt: number = await pageClock(page);
    await page.getByRole("menuitem", { name: "Print or Save as PDF" }).click();

    await expect
      .poll(
        async (): Promise<number> => {
          return await printDialogsOpened(page);
        },
        { timeout: 6000 },
      )
      .toBe(1);

    // From the press to the dialog, on the page's clock.
    const waited: number = (await printDialogOpenedAt(page)) - pressedAt;
    expect(waited).toBeGreaterThanOrEqual(2900);
    expect(waited).toBeLessThan(5500);
    // The rest of the postmortem prints all the same.
    await expect(printout(page)).toContainText("ran out of disk space");

    await letThePictureCome();
  });

  test("printed in the reader's language: German, and Persian right to left", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=1&lang=de");
    await expect(editor(page)).toContainText("ran out of disk space");

    await pressTheBrowsersPrint(page);
    await drawForPaper(page);
    await expect(
      printout(page).locator(".postmortem-printout-eyebrow"),
    ).toHaveText("Postmortem · INC-101");
    await expect(printout(page).locator("[data-fact] dt")).toHaveText([
      "Schweregrad",
      "Begonnen",
      "Zeit bis zur Bestätigung",
      "Zeit bis zur Behebung",
    ]);
    await expect(printout(page).locator("[data-fact] dd").nth(2)).toHaveText(
      "4 Minuten",
    );
    await screenshot(page, "tab-print-german");
    await closeThePrintDialog(page);

    await page.setViewportSize({ width: 1280, height: 900 });
    await openTab(page, "&incident=1&lang=fa");
    await expect(editor(page)).toContainText("ran out of disk space");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");

    await pressTheBrowsersPrint(page);
    await drawForPaper(page);
    await expect(
      printout(page).locator(".postmortem-printout-eyebrow"),
    ).toContainText("گزارش پس از حادثه");
    await expect(printout(page).locator("[data-fact] dt").first()).toHaveText(
      "شدت",
    );

    // Right to left: the title and the first fact from the sheet's right edge.
    const layout: {
      direction: string;
      sheet: number;
      title: number;
      first: number;
      second: number;
    } = await printout(page).evaluate(
      (
        shown: Element,
      ): {
        direction: string;
        sheet: number;
        title: number;
        first: number;
        second: number;
      } => {
        const facts: Array<Element> = Array.from(
          shown.querySelectorAll("[data-fact]"),
        );
        const title: Element = shown.querySelector("h1")!;
        const range: Range = document.createRange();

        range.selectNodeContents(title);

        return {
          direction: window.getComputedStyle(shown).direction,
          sheet: shown.getBoundingClientRect().right,
          title: range.getBoundingClientRect().right,
          first: facts[0]!.getBoundingClientRect().right,
          second: facts[1]!.getBoundingClientRect().right,
        };
      },
    );
    expect(layout.direction).toBe("rtl");
    expect(Math.abs(layout.sheet - layout.title)).toBeLessThan(1);
    expect(Math.abs(layout.sheet - layout.first)).toBeLessThan(1);
    expect(layout.second).toBeLessThan(layout.first);

    await screenshot(page, "tab-print-persian");
    await savePdf(page, "tab-print-persian");
  });

  test("someone who may only read it prints it too, from a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openTab(page, "&incident=1&role=viewer");
    await expect(editor(page)).toContainText("ran out of disk space");

    await catchThePrintDialog(page);
    await page.getByRole("button", { name: "More postmortem options" }).click();

    const item: Locator = page.getByRole("menuitem", {
      name: "Print or Save as PDF",
    });
    await expect(item).toBeVisible();
    await expectNoSidewaysScroll(page);
    await screenshot(page, "tab-print-menu-phone", false);

    await item.click();
    expect(await printDialogsOpened(page)).toBe(1);
    await page.emulateMedia({ media: "print" });
    expect(await onPaper(page)).toEqual(["postmortem-printout"]);
    await expect(printout(page).getByRole("heading", { level: 1 })).toHaveText(
      "Checkout API errors after Postgres disk filled up",
    );
    await expect(printout(page)).toContainText("ran out of disk space");
  });

  test("nothing written yet: the sections, a template, an AI draft or the timeline to start from", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=2");

    await expect(
      page
        .getByTestId("postmortem-summary")
        .getByTestId("postmortem-status-pill"),
    ).toHaveText(/Not Started/);

    const start: Locator = page.getByTestId("postmortem-quick-start");
    await expect(start).toBeVisible();

    // No discussion yet: none beside the postmortem until Comments asks for it.
    await expect(page.getByTestId("postmortem-comments")).toHaveCount(0);

    for (const name of [
      "Postmortem Sections",
      "Apply Template",
      "Generate with AI",
    ]) {
      const button: Locator = start.getByRole("button", { name: name });
      const look: { border: string; background: string } =
        await button.evaluate(
          (element: Element): { border: string; background: string } => {
            const style: CSSStyleDeclaration = window.getComputedStyle(element);

            return {
              border: style.borderTopWidth,
              background: style.backgroundColor,
            };
          },
        );

      expect(look.border).toBe("1px");
      expect(look.background).toBe("rgb(255, 255, 255)");
    }

    await screenshot(page, "tab-empty");

    await page.getByTestId("postmortem-comments-toggle").click();
    await expect(page.getByTestId("postmortem-comments")).toBeVisible();
    await expect(
      page.getByTestId("postmortem-comment-page-text"),
    ).toBeVisible();
    await page.getByTestId("postmortem-comments-close").click();
    await expect(page.getByTestId("postmortem-comments")).toHaveCount(0);

    await start.getByRole("button", { name: "Postmortem Sections" }).click();
    await expect(editor(page).locator("h2").first()).toHaveText("Summary");
    await expect(start).toHaveCount(0);
    await expect
      .poll(async (): Promise<string> => {
        return await serverMarkdown(page);
      })
      .toContain("## Root Cause");
  });

  test("a viewer reads the postmortem and its discussion, with no toolbar and nothing to start from", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=1&role=viewer");

    await expect(editor(page)).toContainText("ran out of disk space");
    await expect(page.getByTestId("document-save-status")).toHaveText(
      /View only/,
    );
    await expect(page.getByRole("button", { name: "Heading 2" })).toHaveCount(
      0,
    );
    await expect(editor(page)).toHaveAttribute("contenteditable", "false");
    await expect(
      page
        .getByTestId("postmortem-summary")
        .getByRole("button", { name: "Add owners" }),
    ).toHaveCount(0);
  });

  /*
   * "If I click on add owners, I should be able to add owners from this
   * page directly instead of going to owners page." The postmortem's
   * owners are the incident's: Add owners - beside "No owners yet.", or the
   * place after the owners - opens the Owners page's own list right here.
   */
  test("Add owners opens the Add owners list right here, and a pick makes them an owner of the incident", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=1");

    const owners: Locator = page.getByTestId("postmortem-owners");
    const more: Locator = owners.getByRole("button", { name: "Add owners" });
    await expect(more).toHaveAttribute("aria-haspopup", "dialog");
    await more.click();

    const list: Locator = page.getByRole("dialog", { name: "Add owners" });
    await expect(list).toBeVisible();
    await expect(more).toHaveAttribute("aria-expanded", "true");
    await expect(
      list.getByRole("combobox", { name: "Search people or teams..." }),
    ).toBeFocused();
    // Alice Smith and the Database Team own it already.
    await expect(list.getByTestId("people-search-option")).toHaveCount(2);
    await expect(list.getByRole("option", { name: /Bob Jones/ })).toBeVisible();
    await expect(list.getByRole("option", { name: /SRE/ })).toBeVisible();

    await list.getByRole("option", { name: /SRE/ }).click();

    // Named at once, the list open for the next, saying what it did.
    await expect(owners).toContainText("SRE");
    await expect(list.getByTestId("people-search-notice-done")).toHaveText(
      "Added SRE.",
    );
    await expect(list.getByTestId("people-search-option")).toHaveCount(1);
    const saves: Array<{ model: string; data: Record<string, unknown> }> =
      await ownerSaves(page);
    expect(saves).toHaveLength(1);
    expect(saves[0]!.model).toBe("IncidentOwnerTeam");
    const saved: string = JSON.stringify(saves[0]!.data);
    expect(saved).toContain(incidentId(1));
    expect(saved).toContain("31000000-0000-4000-8000-0000000000c1");
    expect(saved).not.toContain("isOwnerNotified");
    await screenshot(page, "tab-owners-added", false);

    await page.keyboard.press("Escape");
    await expect(list).toHaveCount(0);
    // Nobody left the incident's Postmortem page.
    expect(new URL(page.url()).pathname).toBe(
      `${PROJECT}/incidents/${incidentId(1)}/postmortem`,
    );
  });

  test("owners=none: No owners yet. with Add owners beside it, and the list stays open as the first owner takes its place", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=1&owners=none");

    const owners: Locator = page.getByTestId("postmortem-owners");
    await expect(owners).toContainText("No owners yet.");
    const add: Locator = owners.getByRole("button", { name: "Add owners" });
    await expect(add).toHaveAttribute("data-testid", "postmortem-add-owners");
    await add.click();

    const list: Locator = page.getByRole("dialog", { name: "Add owners" });
    await expect(list.getByTestId("people-search-option")).toHaveCount(4);
    await screenshot(page, "tab-owners-add-list", false);

    await list.getByRole("option", { name: /Alice Smith/ }).click();

    await expect(owners).toContainText("Alice Smith");
    await expect(owners).not.toContainText("No owners yet.");
    await expect(list.getByTestId("people-search-notice-done")).toHaveText(
      "Added Alice Smith.",
    );
    await expect(
      owners.getByRole("button", { name: "Add owners" }),
    ).toHaveAttribute("aria-expanded", "true");
    const saves: Array<{ model: string; data: Record<string, unknown> }> =
      await ownerSaves(page);
    expect(
      saves.map((save: { model: string }): string => {
        return save.model;
      }),
    ).toEqual(["IncidentOwnerUser"]);
  });

  test("fail=owner-add: a refused owner is said in the list, and nobody is named", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=1&owners=none&fail=owner-add");

    const owners: Locator = page.getByTestId("postmortem-owners");
    await owners.getByRole("button", { name: "Add owners" }).click();
    const list: Locator = page.getByRole("dialog", { name: "Add owners" });
    await list.getByRole("option", { name: /Bob Jones/ }).click();

    await expect(list.getByRole("alert")).toHaveText(
      "This user is already an owner of this incident.",
    );
    await expect(owners).toContainText("No owners yet.");
    await expect(list.getByTestId("people-search-option")).toHaveCount(4);
  });

  test("on a phone the Add owners list opens whole on the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openTab(page, "&incident=1&owners=none");

    await page
      .getByTestId("postmortem-owners")
      .getByRole("button", { name: "Add owners" })
      .click();
    const list: Locator = page.getByRole("dialog", { name: "Add owners" });
    await expect(list.getByTestId("people-search-option")).toHaveCount(4);
    await expect
      .poll(async (): Promise<boolean> => {
        const box: {
          x: number;
          y: number;
          width: number;
          height: number;
        } | null = await list.boundingBox();
        return Boolean(
          box &&
            box.x >= 0 &&
            box.y >= 0 &&
            box.x + box.width <= 390.5 &&
            box.y + box.height <= 844.5,
        );
      }, "the list is whole on screen")
      .toBe(true);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "tab-owners-add-list-phone", false);
  });

  test("its status moves from the pill at the top of the card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTab(page, "&incident=1");

    await page
      .getByTestId("postmortem-summary")
      .getByTestId("postmortem-status-pill")
      .click();
    await page.getByRole("menuitemradio", { name: "Completed" }).click();

    await expect(
      page
        .getByTestId("postmortem-summary")
        .getByTestId("postmortem-status-pill"),
    ).toHaveText(/Completed/);

    const updates: Array<RecordedUpdate> = await updatesSent(page);

    expect(updates).toHaveLength(1);
    expect(updates[0]!.id).toBe(incidentId(1));
    expect(movedTo(updates[0]!)).toBe(COMPLETED);
  });

  test("on a phone, status and owners stack and nothing scrolls sideways", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openTab(page, "&incident=1");

    await expect(
      page.getByTestId("collaborative-editor-content"),
    ).toContainText("ran out of disk space");
    await expectNoSidewaysScroll(page);
    await screenshot(page, "tab-phone");
  });

  test("in dark mode", async ({ page }: { page: Page }) => {
    await page.goto(
      `${PROJECT}/incidents/postmortems?page=tab&incident=1&theme=dark`,
    );
    await expect(
      page.getByTestId("collaborative-editor-content"),
    ).toContainText("ran out of disk space");
    await screenshot(page, "tab-dark");
  });

  test("in German, the postmortem's own words are German", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto(
      `${PROJECT}/incidents/postmortems?page=tab&incident=1&lang=de`,
    );
    await expect(
      page.getByTestId("collaborative-editor-content"),
    ).toContainText("ran out of disk space");
    // The card's title and the comment rail's, in German.
    await expect(page.getByTestId("postmortem-comments")).not.toContainText(
      "open threads",
    );
    await screenshot(page, "tab-german");
  });

  /*
   * A long postmortem's comments (#16271). Beside it they drifted away from
   * the text: by its eighth page they were about something else, and full
   * screen they stood at the first thread. They scroll along with it now -
   * the threads of the text on screen in view, a line along their edge - for
   * as long as the reader leaves the comments themselves alone. `note=long`
   * is a postmortem of some 22 pages with 200 threads on its words, spread
   * as people's are, and Bob Jones to answer them (window.__fixture.bob).
   */
  test.describe("a long postmortem's comments scroll along with it (#16271)", () => {
    // Everything these tests look at, read in one frame: threads by their place in the list, 1 the first.
    interface CommentsNow {
      // How far the postmortem is scrolled, and the comments.
      postmortem: number;
      comments: number;
      open: number;
      // The threads whose words are on screen - all of them, and at all.
      wordsWhole: Array<number>;
      wordsAtAll: Array<number>;
      // The threads the comments show - whole, and at all.
      threadsWhole: Array<number>;
      threadsAtAll: Array<number>;
      marked: Array<number>;
      // Whether the threads marked fit in the comments together.
      doMarkedFit: boolean;
      // What "3 threads above" and "4 threads below" say, 0 while they are away.
      above: number;
      below: number;
    }

    async function commentsNow(page: Page): Promise<CommentsNow> {
      return await page.evaluate((): CommentsNow => {
        const find: (testId: string) => HTMLElement = (
          testId: string,
        ): HTMLElement => {
          return document.querySelector<HTMLElement>(
            `[data-testid="${testId}"]`,
          )!;
        };
        const isFullScreen: boolean =
          find("postmortem-view").getAttribute("data-full-screen") === "true";
        const scroller: HTMLElement = find("postmortem-scroller");
        const list: HTMLElement = find("postmortem-comments-list");
        const listBox: DOMRect = list.getBoundingClientRect();
        // Where the postmortem is read: under the app's sticky header, or the full-screen bar.
        const readFrom: number = isFullScreen
          ? scroller.getBoundingClientRect().top
          : parseFloat(
              getComputedStyle(document.documentElement).getPropertyValue(
                "--app-header-height",
              ) || "0",
            );
        const threads: Array<HTMLElement> = Array.from(
          document.querySelectorAll<HTMLElement>(
            '[data-testid="postmortem-open-threads"] > li',
          ),
        );
        const numbersOf: (
          isOne: (thread: HTMLElement) => boolean,
        ) => Array<number> = (
          isOne: (thread: HTMLElement) => boolean,
        ): Array<number> => {
          return threads.flatMap(
            (thread: HTMLElement, index: number): Array<number> => {
              return isOne(thread) ? [index + 1] : [];
            },
          );
        };
        const wordsOf: (thread: HTMLElement) => Array<DOMRect> = (
          thread: HTMLElement,
        ): Array<DOMRect> => {
          return Array.from(
            find("collaborative-editor-content").querySelectorAll(
              `[data-comment-thread="${thread.dataset["threadId"]}"]`,
            ),
          ).map((words: Element): DOMRect => {
            return words.getBoundingClientRect();
          });
        };
        const marked: Array<DOMRect> = threads
          .filter((thread: HTMLElement): boolean => {
            return thread.dataset["onScreen"] === "true";
          })
          .map((thread: HTMLElement): DOMRect => {
            return thread.getBoundingClientRect();
          });
        const countIn: (testId: string) => number = (
          testId: string,
        ): number => {
          return parseInt(find(testId).textContent || "0", 10) || 0;
        };

        return {
          postmortem: isFullScreen ? scroller.scrollTop : window.scrollY,
          comments: list.scrollTop,
          open: threads.length,
          wordsWhole: numbersOf((thread: HTMLElement): boolean => {
            return wordsOf(thread).some((box: DOMRect): boolean => {
              return box.top >= readFrom && box.bottom <= window.innerHeight;
            });
          }),
          wordsAtAll: numbersOf((thread: HTMLElement): boolean => {
            return wordsOf(thread).some((box: DOMRect): boolean => {
              return box.bottom > readFrom && box.top < window.innerHeight;
            });
          }),
          threadsWhole: numbersOf((thread: HTMLElement): boolean => {
            const box: DOMRect = thread.getBoundingClientRect();
            return (
              box.top >= listBox.top - 2 && box.bottom <= listBox.bottom + 2
            );
          }),
          threadsAtAll: numbersOf((thread: HTMLElement): boolean => {
            const box: DOMRect = thread.getBoundingClientRect();
            return box.bottom > listBox.top && box.top < listBox.bottom;
          }),
          marked: numbersOf((thread: HTMLElement): boolean => {
            return thread.dataset["onScreen"] === "true";
          }),
          doMarkedFit:
            marked.length === 0 ||
            marked[marked.length - 1]!.bottom - marked[0]!.top <=
              list.clientHeight,
          above: countIn("postmortem-threads-above"),
          below: countIn("postmortem-threads-below"),
        };
      });
    }

    // Both have come to rest: a dozen frames in which neither moved.
    async function atRest(page: Page): Promise<CommentsNow> {
      await page.evaluate(async (): Promise<void> => {
        const places: () => string = (): string => {
          return [
            window.scrollY,
            ...["postmortem-scroller", "postmortem-comments-list"].map(
              (testId: string): number => {
                return document.querySelector(`[data-testid="${testId}"]`)!
                  .scrollTop;
              },
            ),
          ].join();
        };
        let last: string = places();

        for (let still: number = 0; still < 12; ) {
          await new Promise<void>((resolve: () => void): void => {
            window.requestAnimationFrame((): void => {
              resolve();
            });
          });
          const now: string = places();
          still = now === last ? still + 1 : 0;
          last = now;
        }
      });

      return await commentsNow(page);
    }

    // The threads of the text on screen are in view and marked, and every other open one is counted.
    function expectInStep(now: CommentsNow, where: string): void {
      // Marked: every thread with its words on screen, and none without.
      expect(now.marked, where).toEqual(expect.arrayContaining(now.wordsWhole));
      expect(now.wordsAtAll, where).toEqual(expect.arrayContaining(now.marked));

      // In view: all of them when they fit, else nothing but them.
      if (now.doMarkedFit) {
        expect(now.threadsWhole, where).toEqual(
          expect.arrayContaining(now.marked),
        );
      } else {
        expect(now.marked, where).toEqual(
          expect.arrayContaining(now.threadsWhole),
        );
      }

      expectAllCounted(now, where);
    }

    // Every open thread is in view, or counted above or below it.
    function expectAllCounted(now: CommentsNow, where: string): void {
      const inView: number = now.open - now.above - now.below;

      expect(inView, where).toBeGreaterThanOrEqual(now.threadsWhole.length);
      expect(inView, where).toBeLessThanOrEqual(now.threadsAtAll.length);
      expect(now.above, where).toBeLessThanOrEqual(now.threadsWhole[0]! - 1);
    }

    async function openLong(page: Page, query: string = ""): Promise<void> {
      await openTab(page, `&incident=1&note=long&frame=app${query}`);
      // Its last section, and the discussion beside it.
      await expect(
        editor(page).getByRole("heading", { name: "Follow-up work" }),
      ).toBeAttached();
      await expect(
        page
          .getByTestId("postmortem-open-threads")
          .getByTestId("postmortem-comment-thread")
          .first(),
      ).toBeVisible();
      await page.mouse.move(500, 500);
      await atRest(page);
    }

    // The wheel turned over the postmortem, as someone reads on (or back), until all has come to rest.
    async function readOn(page: Page, by: number): Promise<CommentsNow> {
      await page.mouse.move(500, 500);
      const { postmortem }: CommentsNow = await commentsNow(page);
      await page.mouse.wheel(0, by);
      await expect
        .poll(async (): Promise<number> => {
          return (await commentsNow(page)).postmortem;
        })
        .not.toBe(postmortem);

      return await atRest(page);
    }

    async function pointAtComments(page: Page): Promise<void> {
      const [list] = await boxesInOneFrame([
        page.getByTestId("postmortem-comments-list"),
      ]);
      await page.mouse.move(
        list!.x + list!.width / 2,
        list!.y + list!.height / 2,
      );
    }

    /*
     * Pressed where it stands, once it stands still, as a hand would. A
     * locator's own click scrolls the page when its first try finds the
     * control still on its way in, and the page's place is what is read here.
     */
    async function pressWhereItStands(
      page: Page,
      locator: Locator,
    ): Promise<void> {
      let last: string = "";

      await expect
        .poll(async (): Promise<boolean> => {
          const [now] = await boxesInOneFrame([locator]);
          const place: string = JSON.stringify(now);
          const isStill: boolean = place === last;
          last = place;

          return isStill;
        })
        .toBe(true);
      await expect(locator).toBeInViewport({ ratio: 1 });

      const [box] = await boxesInOneFrame([locator]);
      await page.mouse.click(box!.x + box!.width / 2, box!.y + box!.height / 2);
    }

    // What is read first: the postmortem's first block under where it is read, by its place in it, and its top.
    interface FirstRead {
      block: number;
      top: number;
    }

    async function firstRead(page: Page): Promise<FirstRead> {
      return await page.evaluate((): FirstRead => {
        const scroller: Element = document.querySelector(
          '[data-testid="postmortem-scroller"]',
        )!;
        const isFullScreen: boolean =
          document
            .querySelector('[data-testid="postmortem-view"]')!
            .getAttribute("data-full-screen") === "true";
        const readFrom: number = isFullScreen
          ? scroller.getBoundingClientRect().top
          : parseFloat(
              getComputedStyle(document.documentElement).getPropertyValue(
                "--app-header-height",
              ) || "0",
            );
        const blocks: Array<Element> = Array.from(
          document.querySelector(
            '[data-testid="collaborative-editor-content"]',
          )!.children,
        );
        const block: number = blocks.findIndex((element: Element): boolean => {
          const box: DOMRect = element.getBoundingClientRect();

          return box.height > 0 && box.bottom > readFrom;
        });

        return { block, top: blocks[block]!.getBoundingClientRect().top };
      });
    }

    // It is where it was on the screen, whatever the lines after it do: they wrap anew in another width.
    async function expectReadWhereItWas(
      page: Page,
      read: FirstRead,
    ): Promise<void> {
      const top: number = await topOf(
        editor(page).locator(`> :nth-child(${read.block + 1})`),
      );

      expect(Math.abs(top - read.top)).toBeLessThan(2);
    }

    function thread(page: Page, number: number): Locator {
      return page
        .getByTestId("postmortem-open-threads")
        .getByTestId("postmortem-comment-thread")
        .nth(number - 1);
    }

    // The words of a thread, by its number in the postmortem.
    function wordsOfThread(page: Page, number: number): Locator {
      return editor(page)
        .locator(`[data-comment-thread$="${String(number).padStart(12, "0")}"]`)
        .first();
    }

    // How far the comments are scrolled, frame by frame, while something is done.
    async function commentsWhile(
      page: Page,
      action: () => Promise<unknown>,
    ): Promise<Array<number>> {
      await page.evaluate((): void => {
        const watched: Window & {
          commentsPlaces?: Array<number>;
          watchComments?: boolean;
        } = window;
        const places: Array<number> = [];
        const list: Element = document.querySelector(
          '[data-testid="postmortem-comments-list"]',
        )!;
        const look: () => void = (): void => {
          places.push(list.scrollTop);

          if (watched.watchComments) {
            window.requestAnimationFrame(look);
          }
        };

        watched.commentsPlaces = places;
        watched.watchComments = true;
        look();
      });
      await action();

      return await page.evaluate((): Array<number> => {
        const watched: Window & {
          commentsPlaces?: Array<number>;
          watchComments?: boolean;
        } = window;
        watched.watchComments = false;

        return watched.commentsPlaces || [];
      });
    }

    // Read from its beginning to its end, a page at a time, and back up to its beginning.
    async function expectInStepAllAlong(page: Page): Promise<void> {
      let now: CommentsNow = await atRest(page);
      const threadsMarked: Set<number> = new Set(now.marked);

      expect(now.comments).toBe(0);
      expect(now.above).toBe(0);
      expect(now.below).toBeGreaterThan(150);
      expectInStep(now, "where it opens");

      for (let last: number = -1; now.postmortem !== last; ) {
        last = now.postmortem;
        const before: CommentsNow = now;

        await page.mouse.wheel(0, 780);
        await expect
          .poll(async (): Promise<boolean> => {
            const { postmortem }: CommentsNow = await commentsNow(page);

            return postmortem > last || (await isAtTheEnd(page));
          })
          .toBe(true);
        now = await atRest(page);
        expectInStep(now, `read on to ${now.postmortem}`);
        // On, or where they were: the comments never go back as someone reads on.
        expect(now.comments).toBeGreaterThanOrEqual(before.comments - 1);

        for (const number of now.marked) {
          threadsMarked.add(number);
        }
      }

      // At the end: each thread was marked beside its words on the way, and the last one is in view.
      expect(now.postmortem).toBeGreaterThan(20000);
      expect(threadsMarked.size).toBe(200);
      expect(now.threadsAtAll).toContain(200);

      now = await readOn(page, -now.postmortem);
      expect(now.postmortem).toBe(0);
      expect(now.comments).toBe(0);
      expectInStep(now, "back at its beginning");
    }

    async function isAtTheEnd(page: Page): Promise<boolean> {
      return await page.evaluate((): boolean => {
        const scroller: Element =
          document
            .querySelector('[data-testid="postmortem-view"]')!
            .getAttribute("data-full-screen") === "true"
            ? document.querySelector('[data-testid="postmortem-scroller"]')!
            : document.scrollingElement!;

        return (
          scroller.scrollTop >=
          scroller.scrollHeight - scroller.clientHeight - 1
        );
      });
    }

    test("the threads of the text on screen are in view and marked all the way down, the others counted above and below", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page);
      await expectInStepAllAlong(page);

      // Eight pages in, where the comments used to be about something else.
      const now: CommentsNow = await readOn(page, 9000);
      expect(now.marked.length).toBeGreaterThan(3);
      expectInStep(now, "eight pages in");
      await expect(
        page.getByTestId("postmortem-threads-above-button"),
      ).toHaveText(`${now.above} threads above`);
      await expect(
        page.getByTestId("postmortem-threads-below-button"),
      ).toHaveText(`${now.below} threads below`);
      await expectNoSidewaysScroll(page);
      await screenshot(page, "tab-long", false);
    });

    test("full screen too; and the words being read keep their place, their threads beside them, going in and coming out", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page);
      await goFullScreen(page);
      await page.mouse.move(500, 500);
      await expectInStepAllAlong(page);

      const fullScreen: CommentsNow = await readOn(page, 9000);
      expect(fullScreen.marked.length).toBeGreaterThan(3);
      expectInStep(fullScreen, "full screen");
      await screenshot(page, "tab-long-full-screen", false);

      // Out of it, and in again: the same words at the same height, and their threads there at once.
      const inFullScreen: FirstRead = await firstRead(page);
      expect(inFullScreen.block).toBeGreaterThan(20);

      await page.keyboard.press("Escape");
      await expect(postmortemView(page)).toHaveAttribute(
        "data-full-screen",
        "false",
      );
      await expectReadWhereItWas(page, inFullScreen);
      expectInStep(await atRest(page), "back in the page");
      await expectReadWhereItWas(page, inFullScreen);

      const inPage: FirstRead = await firstRead(page);
      await fullScreenButton(page).evaluate((button: HTMLElement): void => {
        button.focus({ preventScroll: true });
      });
      await page.keyboard.press("Enter");
      await expect(postmortemView(page)).toHaveAttribute(
        "data-full-screen",
        "true",
      );
      await expectReadWhereItWas(page, inPage);
      expectInStep(await atRest(page), "full screen again");
      await expectReadWhereItWas(page, inPage);
    });

    test("the comments scrolled are the reader's own at once, and go along again when the postmortem is scrolled", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page);
      const reading: CommentsNow = await readOn(page, 9000);

      // The wheel over the comments: they scroll by as much, the postmortem not at all.
      await pointAtComments(page);
      await page.mouse.wheel(0, 2500);
      await expect
        .poll(async (): Promise<number> => {
          return (await commentsNow(page)).comments;
        })
        .toBe(reading.comments + 2500);

      const own: CommentsNow = await atRest(page);
      expect(own.comments).toBe(reading.comments + 2500);
      expect(own.postmortem).toBe(reading.postmortem);
      // Whose words are on screen is said all the same, and where every thread is.
      expect(own.marked).toEqual(reading.marked);
      expect(own.above).toBeGreaterThan(reading.above);
      expectAllCounted(own, "the comments scrolled on");

      // A few lines on in the postmortem, and they are back beside it.
      expectInStep(await readOn(page, 120), "read on");

      // On their way with the postmortem, they stop for a wheel over them - no further than it takes them.
      await page.mouse.wheel(0, 6000);
      await pointAtComments(page);
      await page.mouse.wheel(0, -40);
      const stopped: number = (await commentsNow(page)).comments;
      const places: Array<number> = await commentsWhile(
        page,
        async (): Promise<void> => {
          await atRest(page);
        },
      );
      expect(Math.max(...places)).toBeLessThanOrEqual(stopped + 1);
      expect(Math.min(...places)).toBeGreaterThanOrEqual(stopped - 41);
    });

    test("a reply half written stays where it is, whatever is scrolled, until it is posted", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page);
      const reading: CommentsNow = await readOn(page, 9000);
      const number: number = reading.threadsWhole[0]!;

      await pressWhereItStands(
        page,
        thread(page, number).getByTestId("postmortem-comment-reply-button"),
      );
      const box: Locator = thread(page, number).getByTestId(
        "postmortem-comment-reply-text",
      );
      await expect(box).toBeFocused();
      await page.keyboard.type("It was the retention job, ");
      const boxTop: number = await topOf(box);

      const away: CommentsNow = await readOn(page, 4000);
      expect(away.postmortem).toBe(reading.postmortem + 4000);
      await expect(box).toBeFocused();
      expect(Math.abs((await topOf(box)) - boxTop)).toBeLessThan(2);

      // The focus gone to the postmortem, the words are still in the box: it stays.
      await editor(page).evaluate((element: HTMLElement): void => {
        element.focus({ preventScroll: true });
      });
      await readOn(page, 300);
      expect(Math.abs((await topOf(box)) - boxTop)).toBeLessThan(2);

      await box.click();
      await page.keyboard.press("End");
      await page.keyboard.type("switched off in March.");
      await thread(page, number)
        .getByTestId("postmortem-comment-reply-submit")
        .click();
      await expect(box).toHaveCount(0);
      await expect(thread(page, number)).toContainText(
        "It was the retention job, switched off in March.",
      );
      // Posted, it is still there to be read, until the postmortem is scrolled.
      await expect(thread(page, number)).toBeInViewport();
      expectInStep(await readOn(page, 200), "read on");
    });

    test("a thread pressed takes the postmortem to its words and stays put; words pressed bring their thread beside them", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page);
      await readOn(page, 9000);

      // Some way on in the comments, a thread whose words are pages further down.
      await pointAtComments(page);
      await page.mouse.wheel(0, 2500);
      const own: CommentsNow = await atRest(page);
      const number: number = own.threadsWhole[0]!;
      expect(own.wordsAtAll).not.toContain(number);

      const quote: Locator = thread(page, number).getByTestId(
        "postmortem-comment-quote",
      );
      const quoteTop: number = await topOf(quote);
      await pressWhereItStands(page, quote);
      await expect
        .poll(async (): Promise<Array<number>> => {
          return (await commentsNow(page)).wordsWhole;
        })
        .toContain(number);

      const shown: CommentsNow = await atRest(page);
      await expect(thread(page, number)).toHaveAttribute("data-active", "true");
      expect(shown.marked).toContain(number);
      // The postmortem came to it: it did not move under the pointer.
      expect(shown.comments).toBe(own.comments);
      expect(Math.abs((await topOf(quote)) - quoteTop)).toBeLessThan(2);

      // Read on, the comments go along again.
      const on: CommentsNow = await readOn(page, 1500);
      expectInStep(on, "read on");

      // The comments scrolled off to elsewhere, then words pressed in the postmortem: their thread comes to them.
      await pointAtComments(page);
      await page.mouse.wheel(0, -4000);
      const elsewhere: CommentsNow = await atRest(page);
      const pressed: number = on.wordsWhole[1]!;
      expect(elsewhere.threadsAtAll).not.toContain(pressed);

      await wordsOfThread(page, pressed).click();
      await expect
        .poll(async (): Promise<Array<number>> => {
          return (await commentsNow(page)).threadsWhole;
        })
        .toContain(pressed);
      await expect(thread(page, pressed)).toHaveAttribute(
        "data-active",
        "true",
      );
      expect((await atRest(page)).postmortem).toBe(elsewhere.postmortem);
    });

    test("N threads below and N threads above go through every thread, and skip none", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page, "&threads=40");
      const below: Locator = page.getByTestId(
        "postmortem-threads-below-button",
      );
      const above: Locator = page.getByTestId(
        "postmortem-threads-above-button",
      );
      // Read on to where the comments stand beside the text, their foot on screen.
      const reading: CommentsNow = await readOn(page, 700);
      let now: CommentsNow = reading;

      expect(now.open).toBe(42);

      // From the first thread on.
      if ((await above.count()) > 0) {
        await pressWhereItStands(page, above);
        now = await atRest(page);
      }

      expect(now.comments).toBe(0);
      await expect(above).toHaveCount(0);
      const seen: Set<number> = new Set(now.threadsWhole);
      expect(seen.has(1)).toBe(true);

      // Down to the last thread, the postmortem where it is.
      while ((await below.count()) > 0) {
        const { comments }: CommentsNow = now;
        await pressWhereItStands(page, below);
        await expect
          .poll(async (): Promise<number> => {
            return (await commentsNow(page)).comments;
          })
          .toBeGreaterThan(comments);
        now = await atRest(page);
        expectAllCounted(now, `threads below pressed, at ${now.comments}`);

        for (const number of now.threadsWhole) {
          seen.add(number);
        }
      }

      // The last one is in view, if cut at the foot of the list: nothing is left to count below.
      expect(now.threadsAtAll).toContain(42);
      expect(new Set([...seen, 42]).size).toBe(42);
      expect(now.below).toBe(0);
      expect(now.postmortem).toBe(reading.postmortem);

      // And back up to the first.
      seen.clear();

      while ((await above.count()) > 0) {
        const { comments }: CommentsNow = now;
        await pressWhereItStands(page, above);
        await expect
          .poll(async (): Promise<number> => {
            return (await commentsNow(page)).comments;
          })
          .toBeLessThan(comments);
        now = await atRest(page);

        for (const number of now.threadsWhole) {
          seen.add(number);
        }
      }

      // All but those the last press down had left at the foot of the list.
      expect(seen.has(1)).toBe(true);
      expect(seen.size).toBeGreaterThan(35);
      expect(now.comments).toBe(0);
      expect(now.postmortem).toBe(reading.postmortem);
    });

    test("by keyboard: Tab goes to the threads above, below, then the first in view; Enter goes on, and the focus is never lost", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page, "&threads=40");
      await readOn(page, 9000);
      const focused: Locator = page.locator(":focus");
      const threadWithFocus: () => Promise<number> =
        async (): Promise<number> => {
          return await page.evaluate((): number => {
            const threads: Array<Element> = Array.from(
              document.querySelectorAll(
                '[data-testid="postmortem-open-threads"] > li',
              ),
            );

            return (
              threads.findIndex((candidate: Element): boolean => {
                return candidate.contains(document.activeElement);
              }) + 1
            );
          });
        };

      await page.getByTestId("postmortem-comments-close").focus();
      await page.keyboard.press("Tab");
      await expect(focused).toHaveAttribute(
        "data-testid",
        "postmortem-threads-above-button",
      );
      await page.keyboard.press("Tab");
      await expect(focused).toHaveAttribute(
        "data-testid",
        "postmortem-threads-below-button",
      );

      // Into the comments where they stand, not back at the very first thread; and out the way it came.
      await page.keyboard.press("Tab");
      const inView: CommentsNow = await atRest(page);
      expect(inView.threadsWhole).toContain(await threadWithFocus());
      expect(await threadWithFocus()).toBeGreaterThan(1);

      // Enter on "threads below", on to the last of them: then the focus is on a thread, for the button is gone.
      const below: Locator = page.getByTestId(
        "postmortem-threads-below-button",
      );
      await below.focus();

      while ((await below.count()) > 0) {
        const { below: left }: CommentsNow = await commentsNow(page);
        await expect(below).toBeFocused();
        await page.keyboard.press("Enter");
        await expect
          .poll(async (): Promise<number> => {
            return (await commentsNow(page)).below;
          })
          .toBeLessThan(left);
        await atRest(page);
      }

      expect((await commentsNow(page)).threadsAtAll).toContain(
        await threadWithFocus(),
      );
    });

    test("for someone who asked for less motion, the comments are there at once, after the postmortem has come to rest", async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.emulateMedia({ reducedMotion: "reduce" });
      await openLong(page);
      const before: CommentsNow = await atRest(page);
      let after: CommentsNow = before;
      const places: Array<number> = await commentsWhile(
        page,
        async (): Promise<void> => {
          after = await readOn(page, 9000);
        },
      );

      expect(after.comments).toBeGreaterThan(before.comments + 5000);
      expectInStep(after, "read on");
      // Nowhere in between.
      expect(new Set(places)).toEqual(
        new Set([before.comments, after.comments]),
      );

      // "Threads below" does not slide either.
      const { comments }: CommentsNow = after;
      const jumped: Array<number> = await commentsWhile(
        page,
        async (): Promise<void> => {
          await page.getByTestId("postmortem-threads-below-button").click();
          after = await atRest(page);
        },
      );
      expect(after.comments).toBeGreaterThan(comments);
      expect(new Set(jumped)).toEqual(new Set([comments, after.comments]));
    });

    test("someone else answers, resolves and writes further up: nothing that is being read moves", async ({
      page,
    }: {
      page: Page;
    }) => {
      interface Bob {
        replies: (number: number, note: string) => void;
        resolves: (number: number) => void;
        pastes: (paragraphs: Array<string>) => void;
      }

      await openLong(page);
      const reading: CommentsNow = await readOn(page, 9000);
      const words: Locator = wordsOfThread(page, reading.wordsWhole[1]!);
      const beside: Locator = page.locator(
        `[data-testid="postmortem-comment-thread"][data-thread-id$="${String(
          reading.threadsWhole[0]!,
        ).padStart(12, "0")}"]`,
      );
      const [wordsBefore, besideBefore] = (await boxesInOneFrame([
        words,
        beside,
      ])) as [FrameBox, FrameBox];

      const expectNothingMoved: () => Promise<void> =
        async (): Promise<void> => {
          await atRest(page);
          const [wordsNow, besideNow] = (await boxesInOneFrame([
            words,
            beside,
          ])) as [FrameBox, FrameBox];
          expect(Math.abs(wordsNow.y - wordsBefore.y)).toBeLessThan(2);
          expect(Math.abs(besideNow.y - besideBefore.y)).toBeLessThan(2);
        };

      // A long answer to a thread far above.
      await page.evaluate((): void => {
        (
          window as unknown as { __fixture: { bob: Bob } }
        ).__fixture.bob.replies(
          20,
          "That was the old retention job, I think. It ran every night until March, then somebody switched it off, and nobody noticed for a month.",
        );
      });
      await expect(thread(page, 20)).toContainText("the old retention job");
      await expectNothingMoved();

      // Another one there resolved, and gone from the list.
      await page.evaluate((): void => {
        (
          window as unknown as { __fixture: { bob: Bob } }
        ).__fixture.bob.resolves(30);
      });
      await expect
        .poll(async (): Promise<number> => {
          return (await commentsNow(page)).open;
        })
        .toBe(reading.open - 1);
      await expectNothingMoved();
      expect((await commentsNow(page)).above).toBe(reading.above - 1);

      // Twelve paragraphs of his at the top of the postmortem: the words being read stay at their height.
      await page.evaluate((): void => {
        (window as unknown as { __fixture: { bob: Bob } }).__fixture.bob.pastes(
          Array.from(
            { length: 12 },
            (_value: unknown, index: number): string => {
              return `Addendum ${index + 1}. The numbers were checked again after the review.`;
            },
          ),
        );
      });
      await expect(editor(page)).toContainText("Addendum 12.");
      const after: CommentsNow = await atRest(page);
      expect(after.postmortem).toBeGreaterThan(reading.postmortem + 300);
      expect(Math.abs((await topOf(words)) - wordsBefore.y)).toBeLessThan(2);
      expectInStep(after, "twelve paragraphs put in above");
    });

    test("words commented deep in it: the postmortem stays where it is, and the new thread opens beside them", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page);
      const reading: CommentsNow = await readOn(page, 9000);
      // A paragraph nobody commented on, on screen: dragged over from its first word to its last.
      const paragraphs: Locator = page
        .getByTestId("collaborative-editor-content")
        .locator("> p");
      const paragraph: Locator = paragraphs.nth(
        await paragraphs.evaluateAll((all: Array<Element>): number => {
          return all.findIndex((one: Element): boolean => {
            const place: DOMRect = one.getBoundingClientRect();

            return (
              place.top > 300 &&
              place.bottom < 800 &&
              !one.querySelector("[data-comment-thread]")
            );
          });
        }),
      );
      const words: string = (await paragraph.textContent())!;
      const [place] = await boxesInOneFrame([paragraph]);
      await page.mouse.move(place!.x + 1, place!.y + 12);
      await page.mouse.down();
      await page.mouse.move(
        place!.x + place!.width - 1,
        place!.y + place!.height - 12,
        { steps: 5 },
      );
      await page.mouse.up();
      await expect
        .poll(async (): Promise<string> => {
          return await page.evaluate((): string => {
            return window.getSelection()!.toString();
          });
        })
        .toBe(words);
      await pressWhereItStands(
        page,
        page.getByTestId("collaborative-editor-comment"),
      );
      const box: Locator = page.getByTestId("postmortem-comment-new-thread");
      await expect(box).toBeInViewport({ ratio: 1 });
      await expect(box).toContainText(words);
      expect((await atRest(page)).postmortem).toBe(reading.postmortem);

      await page.keyboard.type("Is this in the runbook?");
      await pressWhereItStands(
        page,
        box.getByTestId("postmortem-comment-new-submit"),
      );

      const written: Locator = page
        .getByTestId("postmortem-comment-thread")
        .filter({ hasText: "Is this in the runbook?" });
      await expect(written).toBeInViewport({ ratio: 1 });
      const after: CommentsNow = await atRest(page);
      expect(after.open).toBe(reading.open + 1);
      expect(after.postmortem).toBe(reading.postmortem);
      // In its place among the threads of the text on screen, which need not all fit beside it.
      expectInStep(after, "a new thread");
      await expect(written).toHaveAttribute("data-on-screen", "true");
    });

    test("read on, no thread is drawn anew and next to nothing is measured", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page);
      await readOn(page, 3000);

      await page.evaluate((): void => {
        const watched: Window & {
          drawn?: Array<string>;
          boxesRead?: number;
          framesSeen?: number;
          isWatched?: boolean;
        } = window;
        const read: Element["getBoundingClientRect"] =
          Element.prototype.getBoundingClientRect;

        watched.drawn = [];
        watched.boxesRead = 0;
        watched.framesSeen = 0;
        watched.isWatched = true;
        Element.prototype.getBoundingClientRect = function (
          this: Element,
        ): DOMRect {
          watched.boxesRead = (watched.boxesRead || 0) + 1;

          return read.call(this);
        };
        new MutationObserver((changes: Array<MutationRecord>): void => {
          for (const change of changes) {
            const what: string =
              change.type === "attributes"
                ? String(change.attributeName)
                : change.type;

            if (!watched.drawn!.includes(what)) {
              watched.drawn!.push(what);
            }
          }
        }).observe(
          document.querySelector('[data-testid="postmortem-open-threads"]')!,
          {
            attributes: true,
            childList: true,
            characterData: true,
            subtree: true,
          },
        );

        const count: () => void = (): void => {
          watched.framesSeen = (watched.framesSeen || 0) + 1;

          if (watched.isWatched) {
            window.requestAnimationFrame(count);
          }
        };
        window.requestAnimationFrame(count);
      });

      await page.mouse.move(500, 500);

      for (let turn: number = 0; turn < 20; turn++) {
        await page.mouse.wheel(0, 300);
      }

      const counts: { drawn: Array<string>; perFrame: number } =
        await page.evaluate((): { drawn: Array<string>; perFrame: number } => {
          const watched: Window & {
            drawn?: Array<string>;
            boxesRead?: number;
            framesSeen?: number;
            isWatched?: boolean;
          } = window;
          watched.isWatched = false;

          return {
            drawn: watched.drawn || [],
            perFrame: (watched.boxesRead || 0) / (watched.framesSeen || 1),
          };
        });

      // The marks, and nothing else: 400 boxes a frame were 200 threads and their words.
      expect(counts.drawn).toEqual(["data-on-screen"]);
      expect(counts.perFrame).toBeLessThan(40);
      expectInStep(await atRest(page), "twenty turns of the wheel on");
    });

    test("a short discussion has nothing to scroll: the wheel over it scrolls the postmortem", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page, "&threads=1");
      await expect(
        page.getByTestId("postmortem-threads-below-button"),
      ).toHaveCount(0);
      await expect(
        page.getByTestId("postmortem-threads-above-button"),
      ).toHaveCount(0);

      await pointAtComments(page);
      await page.mouse.wheel(0, 600);
      await expect
        .poll(async (): Promise<number> => {
          return (await commentsNow(page)).postmortem;
        })
        .toBe(600);
      expect((await atRest(page)).comments).toBe(0);
    });

    test("with no room beside it they are under it, all of them: nothing goes along, nothing is marked or counted", async ({
      page,
    }: {
      page: Page;
    }) => {
      for (const viewport of [
        { width: 1100, height: 800 },
        { width: 390, height: 844 },
      ]) {
        await page.setViewportSize(viewport);
        await openTab(page, "&incident=1&note=long&threads=30&frame=app");
        await expect(thread(page, 1)).toBeVisible();
        await atRest(page);

        const list: Locator = page.getByTestId("postmortem-comments-list");
        const [postmortemBox, listBox] = await boxesInOneFrame([
          page.getByTestId("postmortem-document"),
          list,
        ]);
        expect(listBox!.y).toBeGreaterThan(
          postmortemBox!.y + postmortemBox!.height,
        );
        // As tall as what is in it: a part of the page, scrolled with it.
        expect(
          await list.evaluate((element: Element): boolean => {
            return element.scrollHeight <= element.clientHeight + 1;
          }),
        ).toBe(true);
        await expect(page.locator("[data-on-screen]")).toHaveCount(0);
        await expect(page.getByTestId("postmortem-threads-above")).toBeHidden();
        await expect(page.getByTestId("postmortem-threads-below")).toBeHidden();
        await expectNoSidewaysScroll(page);

        // Words pressed still bring their thread into view, down the page.
        await wordsOfThread(page, 1).click();
        await expect(thread(page, 1)).toBeInViewport();
        await expect(thread(page, 1)).toHaveAttribute("data-active", "true");
      }

      await screenshot(page, "tab-long-phone", false);
    });

    test("in dark mode, in the page and full screen", async ({
      page,
    }: {
      page: Page;
    }) => {
      await openLong(page, "&theme=dark");
      const now: CommentsNow = await readOn(page, 9000);
      expectInStep(now, "eight pages in");

      // What fades the comments at their edges is the card's own dark, not white.
      const fades: Array<string> = await page.evaluate((): Array<string> => {
        const list: Element = document.querySelector(
          '[data-testid="postmortem-comments-list"]',
        )!;

        return Array.from(list.parentElement!.children)
          .filter((element: Element): boolean => {
            return (
              element.getAttribute("aria-hidden") === "true" &&
              getComputedStyle(element).display !== "none"
            );
          })
          .map((element: Element): string => {
            return getComputedStyle(element).backgroundImage;
          });
      });
      expect(fades).toHaveLength(2);

      for (const fade of fades) {
        expect(fade).toContain("rgb(23, 32, 51)");
        expect(fade).not.toContain("255, 255, 255");
      }

      await screenshot(page, "tab-long-dark", false);
      await goFullScreen(page);
      await page.mouse.move(500, 500);
      expectInStep(await readOn(page, 9000), "full screen");
      await screenshot(page, "tab-long-full-screen-dark", false);
    });
  });
});

/*
 * What a postmortem says will be done: how much each action item matters and
 * the ticket its work is tracked by (#16786), on the incident's Postmortem
 * page and in Incidents -> Action Items.
 */
test.describe("action items", () => {
  const TICKET: string = "https://acme.atlassian.net/browse/OPS-1234";
  const ARCHIVING: string = "Automate WAL archiving to object storage";
  const PAGING: string =
    "Page the on-call engineer of the team that owns the database, and not a channel nobody watches at night, when a primary's disk fills up";
  const GROWING: string = "Write down how to grow a primary's disk";
  const WEBHOOKS: string = "Retry webhooks from a queue of their own";
  const ALERTING: string = "Alert at 80% disk usage instead of 95%";

  function item(page: Page, title: string): Locator {
    return page
      .getByTestId("postmortem-action-item")
      .filter({ has: page.getByText(title, { exact: true }) });
  }

  async function openItems(page: Page, query: string = ""): Promise<void> {
    await page.goto(
      `${PROJECT}/incidents/postmortems?page=tab&incident=1&items=1${query}`,
    );
    await expect(page.getByTestId("postmortem-action-item")).toHaveCount(4);
  }

  // The card alone, scrolled to: it is below the postmortem.
  async function cardScreenshot(page: Page, name: string): Promise<void> {
    await fs.mkdir(SCREENSHOTS, { recursive: true });
    await page.getByTestId("postmortem-action-items").screenshot({
      path: path.join(SCREENSHOTS, `${name}.png`),
      animations: "disabled",
    });
  }

  async function openEdit(page: Page, title: string): Promise<void> {
    await item(page, title).getByTestId("postmortem-action-item-more").click();
    await page.getByRole("menuitem", { name: "Edit Action Item" }).click();
    await expect(
      dialog(page).getByRole("heading", { name: "Edit Action Item" }),
    ).toBeVisible();
  }

  /*
   * An item's link, on one line inside its row, however long its address:
   * its box, and whether its words are cut short.
   */
  async function expectLinkOnItsLine(
    page: Page,
    title: string,
    isCutShort: boolean,
  ): Promise<void> {
    const row: Locator = item(page, title);
    const link: Locator = row.getByTestId("postmortem-action-item-link");
    const [rowBox, linkBox] = (await boxesInOneFrame([row, link])) as [
      FrameBox,
      FrameBox,
    ];

    expect(linkBox.x + linkBox.width).toBeLessThanOrEqual(
      rowBox.x + rowBox.width + 1,
    );
    expect(linkBox.height).toBeLessThan(24);
    expect(
      await link
        .locator("bdi > span")
        .first()
        .evaluate((words: Element): boolean => {
          return words.scrollWidth > words.clientWidth;
        }),
    ).toBe(isCutShort);
  }

  test("each says how much it matters, and opens its ticket in a new tab", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openItems(page);

    await expect(
      item(page, ARCHIVING).getByTestId("postmortem-action-item-priority"),
    ).toHaveText("High priority");
    await expect(
      item(page, PAGING).getByTestId("postmortem-action-item-priority"),
    ).toHaveText("Low priority");

    const link: Locator = item(page, ARCHIVING).getByRole("link", {
      name: /acme\.atlassian\.net/,
    });
    await expect(link).toHaveAttribute("href", TICKET);
    await expect(link).toHaveAttribute("target", "_blank");
    await expectLinkOnItsLine(page, ARCHIVING, false);
    await expectLinkOnItsLine(page, PAGING, true);

    // Nobody gave this one a priority, or a ticket.
    await expect(item(page, GROWING)).toContainText("No owner");
    await expect(
      item(page, GROWING).getByTestId("postmortem-action-item-priority"),
    ).toHaveCount(0);
    await expect(
      item(page, GROWING).getByTestId("postmortem-action-item-link"),
    ).toHaveCount(0);

    await expectNoSidewaysScroll(page);
    await cardScreenshot(page, "action-items");
  });

  test("Edit Action Item takes a priority and the address of a ticket", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openItems(page);
    await openEdit(page, GROWING);
    await screenshot(page, "action-item-edit", false);

    await dialog(page)
      .getByRole("combobox", { name: /^Priority/ })
      .click();
    await expect(
      page.locator(".ou-select__menu").getByRole("option"),
    ).toHaveText(["High", "Medium", "Low"]);
    await screenshot(page, "action-item-edit-priority", false);
    await page.getByRole("option", { name: "High", exact: true }).click();

    // A ticket's number alone is no address.
    const link: Locator = dialog(page).getByRole("textbox", { name: /^Link/ });
    await link.fill("OPS-1235");
    await dialog(page).getByTestId("modal-footer-submit-button").click();
    await expect(dialog(page)).toContainText(
      "A link must be a full web address, starting with https:// or http://.",
    );
    expect(await updatesSent(page)).toEqual([]);
    await screenshot(page, "action-item-edit-refused", false);

    await link.fill("https://acme.atlassian.net/browse/OPS-1235");
    await dialog(page).getByTestId("modal-footer-submit-button").click();
    await expect(dialog(page)).toHaveCount(0);

    await expect(
      item(page, GROWING).getByTestId("postmortem-action-item-priority"),
    ).toHaveText("High priority");
    await expect(
      item(page, GROWING).getByTestId("postmortem-action-item-link"),
    ).toHaveAttribute("href", "https://acme.atlassian.net/browse/OPS-1235");

    const [update, ...others] = await updatesSent(page);
    expect(others).toEqual([]);
    expect(update!.model).toBe("IncidentPostmortemActionItem");
    expect(update!.data["title"]).toBe(GROWING);
    expect(update!.data["priority"]).toBe("High");
    expect(update!.data["link"]).toEqual({
      _type: "URL",
      value: "https://acme.atlassian.net/browse/OPS-1235",
    });
  });

  test("on a phone, a long address is cut to its line and the dialog fits", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openItems(page);

    // Cut in its middle: the ticket's number is what people look for.
    await expectLinkOnItsLine(page, ARCHIVING, true);
    const ticket: Locator = item(page, ARCHIVING).getByTestId(
      "postmortem-action-item-link",
    );
    const [linkBox, numberBox] = (await boxesInOneFrame([
      ticket,
      ticket.getByText("/OPS-1234", { exact: true }),
    ])) as [FrameBox, FrameBox];
    expect(numberBox.x + numberBox.width).toBeLessThanOrEqual(
      linkBox.x + linkBox.width + 1,
    );
    await expectLinkOnItsLine(page, PAGING, true);
    await expectNoSidewaysScroll(page);
    await cardScreenshot(page, "action-items-phone");

    await openEdit(page, PAGING);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "action-item-edit-phone", false);
  });

  test("in dark mode, and in German and Persian", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openItems(page, "&theme=dark");
    await cardScreenshot(page, "action-items-dark");
    await openEdit(page, ARCHIVING);
    await screenshot(page, "action-item-edit-dark", false);

    await openItems(page, "&lang=de");
    await expect(
      item(page, ARCHIVING).getByTestId("postmortem-action-item-priority"),
    ).toHaveText("Hohe Priorität");
    await cardScreenshot(page, "action-items-german");

    await openItems(page, "&lang=fa");
    await expect(
      item(page, ARCHIVING).getByTestId("postmortem-action-item-priority"),
    ).toHaveText("اولویت بالا");
    await expectLinkOnItsLine(page, PAGING, true);
    await cardScreenshot(page, "action-items-persian");
  });

  // -- The project's list ---------------------------------------------------

  async function openProjectItems(
    page: Page,
    query: string = "",
  ): Promise<void> {
    await page.goto(`${PROJECT}/incidents/postmortems?page=items${query}`);
    await expect(
      page.getByText(ARCHIVING, { exact: true }).first(),
    ).toBeVisible();
  }

  /*
   * The list fits its card: every column's name is in sight, none of them
   * under the row's View.
   */
  async function expectListToFitItsCard(page: Page): Promise<void> {
    await expect
      .poll(async (): Promise<number> => {
        return page.getByTestId("table-scroll").evaluate((box: Element) => {
          return box.scrollWidth - box.clientWidth;
        });
      })
      .toBeLessThanOrEqual(1);
  }

  test("Incidents -> Action Items: by due date, and by priority the most pressing first", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openProjectItems(page);
    await expectListToFitItsCard(page);
    await expect(
      page.getByRole("columnheader", { name: "Due Date" }),
    ).toBeVisible();

    const rows: Locator = page.locator("tbody tr");
    await expect(rows).toHaveCount(5);
    // Overdue first, then what is due next, then what has no date.
    await expect(rows.nth(0)).toContainText(PAGING);
    await expect(rows.nth(1)).toContainText(ARCHIVING);

    const ticket: Locator = row(page, ARCHIVING).getByTestId(
      "postmortem-action-item-link",
    );
    await expect(ticket).toHaveAttribute("href", TICKET);
    await expect(ticket).toHaveAttribute("target", "_blank");

    // The incident sits under the item.
    await expect(row(page, ARCHIVING).locator("td").nth(1)).toContainText(
      "INC-",
    );

    await expectNoSidewaysScroll(page);
    await screenshot(page, "action-items-list");

    await page
      .getByRole("columnheader", { name: "Priority" })
      .getByRole("button")
      .click();
    await expect(
      page.locator("tbody").getByTestId("postmortem-action-item-priority"),
    ).toHaveText(["High", "High", "Medium", "Low"]);
    await expect(rows.nth(2)).toContainText(ALERTING);
    await expect(rows.nth(4)).toContainText(GROWING);
    await screenshot(page, "action-items-list-by-priority");

    // A wide screen has the room for a column of its own.
    await page.setViewportSize({ width: 1920, height: 1000 });
    await openProjectItems(page);
    await expect(
      page.getByRole("columnheader", { name: "Incident" }),
    ).toBeVisible();
    await expectListToFitItsCard(page);
    await screenshot(page, "action-items-list-wide");

    // The list opens an item's postmortem, and its ticket only from its link.
    await expect(
      row(page, WEBHOOKS).getByRole("link", { name: WEBHOOKS }),
    ).toHaveAttribute("href", new RegExp(`${incidentId(2)}/postmortem`));
  });

  test("the list on a phone, in dark mode, in German and in Persian", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openProjectItems(page, "&theme=dark");
    await screenshot(page, "action-items-list-dark");
    await openProjectItems(page, "&lang=de");
    await expectListToFitItsCard(page);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "action-items-list-german");
    await openProjectItems(page, "&lang=fa");
    await expectListToFitItsCard(page);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "action-items-list-persian");

    await page.setViewportSize({ width: 390, height: 844 });
    await openProjectItems(page);
    // A phone's card says how much an item matters, too.
    await expect(
      page.getByTestId("postmortem-action-item-priority").first(),
    ).toBeVisible();
    await expectNoSidewaysScroll(page);
    await screenshot(page, "action-items-list-phone");
  });
});

/*
 * Each Built-in tag keeps its name's line in a table row, so a page's
 * built-in rows are one height whatever the name.
 */
async function expectBuiltInTagsOnTheirNamesLine(page: Page): Promise<void> {
  const offsets: Array<number> = await page.evaluate((): Array<number> => {
    return Array.from(
      document.querySelectorAll('[data-testid="state-settings-built-in"]'),
    ).map((tag: Element): number => {
      const pill: Element | null = tag.parentElement!.querySelector(
        '[data-testid="pill"]',
      );
      const tagBox: DOMRect = tag.getBoundingClientRect();
      const pillBox: DOMRect = pill!.getBoundingClientRect();

      return Math.abs(
        tagBox.top + tagBox.height / 2 - (pillBox.top + pillBox.height / 2),
      );
    });
  });

  expect(offsets).toHaveLength(3);
  for (const offset of offsets) {
    expect(offset).toBeLessThan(3);
  }
}

test.describe("Incidents -> Settings -> Postmortem Statuses", () => {
  async function openSettings(page: Page, query: string = ""): Promise<void> {
    await page.goto(`${PROJECT}/incidents/postmortems?page=settings${query}`);
    await expect(page.getByTestId("state-settings-name").first()).toBeVisible();
  }

  test("lists the statuses top first, each with what it counts as, the built-in ones marked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSettings(page);

    await expect(page.getByTestId("state-settings-name")).toHaveText([
      /Not Started/,
      /Draft/,
      /Completed/,
      /Not Needed/,
    ]);
    await expect(page.getByTestId("state-settings-counts-as")).toHaveText([
      "Not started",
      "In progress",
      "Done",
      "Done",
    ]);
    await expect(page.getByTestId("state-settings-built-in")).toHaveCount(3);
    await expectBuiltInTagsOnTheirNamesLine(page);

    await screenshot(page, "settings");
  });

  test("a status of the project's own counts by where it sits, and an archived one is folded away", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSettings(page, "&custom=1");

    await expect(page.getByTestId("state-settings-name")).toHaveText([
      /Not Started/,
      /Draft/,
      /In Review/,
      /Completed/,
      /Not Needed/,
    ]);
    await expect(page.getByTestId("state-settings-counts-as")).toHaveText([
      "Not started",
      "In progress",
      "In progress",
      "Done",
      "Done",
    ]);
    await expect(page.getByTestId("archived-values-section")).toContainText(
      "Archived Postmortem Statuses",
    );

    /*
     * With a status of the project's own its description is the longest, the
     * Name column the narrowest: here the tags wrapped under "Not Started"
     * and "Completed" but not "Draft".
     */
    await expectBuiltInTagsOnTheirNamesLine(page);

    await screenshot(page, "settings-custom");
  });
});

/*
 * The fixture loads its locales as the Dashboard does (#8645). It imported
 * German whole, parsed on every page load of every test. English is in the
 * bundle now, and each other language a chunk of its own, loaded only by a
 * page drawn in it (SuiteHelpers/FixtureLocales.js), built as the Dashboard
 * ships it (SuiteHelpers/FixtureLocalesBuild.js).
 */
describePageLanguages({
  languages: ["de", "fa"],
  address: (language: string): string => {
    return `${PROJECT}/incidents/postmortems?page=list${language === "en" ? "" : `&lang=${language}`}`;
  },
});
