import { Locator, Page, expect, test } from "@playwright/test";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import {
  dropdownControl,
  listDropdownOptions,
  pickDropdownOption,
  shownDropdownValue,
} from "../SuiteHelpers/Dropdowns";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";

/*
 * The pagination footer under every table, log and trace list, in a real
 * browser over an in-memory list of monitors (see Fixture/Fixture.js for the
 * query string). Each test drives the bar the way a reader does - a click, a
 * key, the rows-per-page select, the jump dialog - and checks both what the
 * bar now says and what the list was asked to fetch, "page/size", in
 * [data-testid=navigations].
 */

type OpenFunction = (page: Page, query?: string) => Promise<Locator>;

// Opens the list and returns the footer, by its landmark name.
const open: OpenFunction = async (
  page: Page,
  query: string = "",
): Promise<Locator> => {
  await page.goto(`/?${query}`);
  const footer: Locator = page.getByRole("navigation", {
    name: "Pagination for Monitors",
  });
  await expect(footer).toBeVisible();
  return footer;
};

type PageButtonFunction = (footer: Locator, pageNumber: number) => Locator;

// Any page number but the current one is named for where it goes.
const pageButton: PageButtonFunction = (
  footer: Locator,
  pageNumber: number,
): Locator => {
  return footer.getByRole("button", {
    name: `Go to page ${pageNumber}`,
    exact: true,
  });
};

type CurrentPageFunction = (footer: Locator) => Locator;

const currentPage: CurrentPageFunction = (footer: Locator): Locator => {
  return footer.locator('[aria-current="page"]');
};

type PageListFunction = (footer: Locator) => Locator;

/*
 * The numbered list, page numbers and gaps ("…") in order. Asserted with
 * toHaveText, which waits for the bar to re-render after a click.
 */
const pageList: PageListFunction = (footer: Locator): Locator => {
  return footer.locator(
    '[data-testid^="pagination-page-"], [data-testid^="pagination-ellipsis-"]',
  );
};

type GoToPageDialogFunction = (page: Page) => Locator;

const goToPageDialog: GoToPageDialogFunction = (page: Page): Locator => {
  return page.getByRole("dialog", { name: "Go to page" });
};

type RowsFunction = (page: Page) => Locator;

const rows: RowsFunction = (page: Page): Locator => {
  return page.getByRole("list", { name: "Monitors" }).getByRole("listitem");
};

test.describe("a list that fits on the bar", () => {
  test("arrows and page numbers move through the list, and the ends disable the arrows", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=23");
    const previous: Locator = footer.getByRole("button", {
      name: "Go to previous page",
    });
    const next: Locator = footer.getByRole("button", {
      name: "Go to next page",
    });

    // Three pages, all on the bar, no gaps.
    await expect(pageList(footer)).toHaveText(["1", "2", "3"]);
    await expect(currentPage(footer)).toHaveText("1");
    await expect(currentPage(footer)).toHaveAccessibleName("Page 1");
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 1-10 of 23 monitors",
    );
    await expect(previous).toBeDisabled();
    await expect(next).toBeEnabled();

    await next.click();
    await expect(currentPage(footer)).toHaveText("2");
    await expect(rows(page).first()).toHaveText("Monitor 11");
    await expect(previous).toBeEnabled();

    // The last page is short: the summary and the rows say so.
    await pageButton(footer, 3).click();
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 21-23 of 23 monitors",
    );
    await expect(rows(page)).toHaveText([
      "Monitor 21",
      "Monitor 22",
      "Monitor 23",
    ]);
    await expect(next).toBeDisabled();

    await previous.click();
    await expect(currentPage(footer)).toHaveText("2");
    await expect(page.getByTestId("navigations")).toHaveText("2/10 3/10 2/10");
  });

  /*
   * #22017: the number of the page the reader is on did nothing. It is the
   * one place on every bar that says "page", so it asks which one to see.
   */
  test("the page already shown opens the jump dialog, and Enter goes there", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=23&page=2");

    await currentPage(footer).click();

    const dialog: Locator = goToPageDialog(page);
    await expect(dialog).toHaveAccessibleDescription(
      "This list has 3 pages. Enter the one you want to see.",
    );
    await expect(dialog.getByLabel("Page number")).toBeFocused();
    // Opening it asked the list for nothing.
    await expect(page.getByTestId("navigations")).toHaveText("");

    await page.keyboard.type("3");
    await page.keyboard.press("Enter");

    await expect(dialog).toBeHidden();
    await expect(currentPage(footer)).toHaveText("3");
    await expect(page.getByTestId("navigations")).toHaveText("3/10");
  });

  test("a double click on a page number goes there, and opens nothing over it", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=23");

    await pageButton(footer, 2).dblclick();

    await expect(currentPage(footer)).toHaveText("2");
    await expect(goToPageDialog(page)).toHaveCount(0);
    await expect(page.getByTestId("navigations")).toHaveText("2/10");
  });

  test("the only page there is opens nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=5");

    await currentPage(footer).click();

    await expect(goToPageDialog(page)).toHaveCount(0);
    await expect(currentPage(footer)).not.toHaveAttribute("aria-haspopup");
  });

  test("the keyboard walks the bar and Enter or Space turns the page, keeping focus", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=23");
    const select: Locator = footer.getByLabel("Rows per page");

    await select.focus();
    // The disabled "previous" arrow is skipped: the next stop is page 1.
    await page.keyboard.press("Tab");
    await expect(currentPage(footer)).toBeFocused();

    await page.keyboard.press("Tab");
    await expect(pageButton(footer, 2)).toBeFocused();
    await page.keyboard.press("Enter");

    // The button pressed is now the current page, and still has focus.
    await expect(currentPage(footer)).toHaveText("2");
    await expect(currentPage(footer)).toBeFocused();

    await page.keyboard.press("Tab");
    await expect(pageButton(footer, 3)).toBeFocused();
    await page.keyboard.press("Space");
    await expect(currentPage(footer)).toHaveText("3");

    // "Next" is disabled on the last page, so Tab leaves the bar.
    await page.keyboard.press("Tab");
    await expect(
      footer.getByRole("button", { name: "Go to next page" }),
    ).not.toBeFocused();
    await expect(page.getByTestId("navigations")).toHaveText("2/10 3/10");
  });

  test("one monitor and none read as a sentence, and an empty list cannot page", async ({
    page,
  }: {
    page: Page;
  }) => {
    let footer: Locator = await open(page, "total=1");
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 1 of 1 monitor",
    );

    footer = await open(page, "total=0");
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "No monitors",
    );
    await expect(pageList(footer)).toHaveText(["1"]);
    await expect(
      footer.getByRole("button", { name: "Go to previous page" }),
    ).toBeDisabled();
    await expect(
      footer.getByRole("button", { name: "Go to next page" }),
    ).toBeDisabled();
  });
});

test.describe("a long list", () => {
  test("the bar keeps both ends and collapses what lies between", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=1000");

    await expect(pageList(footer)).toHaveText(["1", "2", "3", "…", "100"]);
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 1-10 of 1,000 monitors",
    );

    // The last page is one click away, and the gap moves to the other side.
    await pageButton(footer, 100).click();
    await expect(pageList(footer)).toHaveText(["1", "…", "98", "99", "100"]);
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 991-1,000 of 1,000 monitors",
    );

    // From the middle there is a gap on each side.
    await page.goto("/?total=1000&page=50");
    await expect(pageList(footer)).toHaveText(["1", "…", "50", "…", "100"]);
    await expect(
      footer.getByRole("button", { name: "Go to a page in between" }),
    ).toHaveCount(2);

    /*
     * A gap never stands in for a single page: from page 3 only page 2 lies
     * between it and page 1, so it is shown rather than collapsed. From page
     * 4 two pages lie there, and they collapse.
     */
    await page.goto("/?total=1000&page=3");
    await expect(pageList(footer)).toHaveText(["1", "2", "3", "…", "100"]);
    await page.goto("/?total=1000&page=4");
    await expect(pageList(footer)).toHaveText(["1", "…", "4", "…", "100"]);
  });

  test("a gap opens the jump dialog, which takes a number and Enter", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=1000");

    await footer
      .getByRole("button", { name: "Go to a page in between" })
      .click();

    const dialog: Locator = page.getByRole("dialog", { name: "Go to page" });
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveAccessibleDescription(
      "This list has 100 pages. Enter the one you want to see.",
    );

    const input: Locator = dialog.getByLabel("Page number");
    const submit: Locator = dialog.getByRole("button", {
      name: "Go to page",
      exact: true,
    });

    // The number box has focus, and the button waits for a number.
    await expect(input).toBeFocused();
    await expect(input).toHaveAttribute("placeholder", "1-100");
    await expect(submit).toBeDisabled();

    await page.keyboard.type("42");
    await expect(submit).toBeEnabled();
    await page.keyboard.press("Enter");

    await expect(dialog).toBeHidden();
    await expect(currentPage(footer)).toHaveText("42");
    await expect(pageList(footer)).toHaveText(["1", "…", "42", "…", "100"]);
    await expect(rows(page).first()).toHaveText("Monitor 411");
    await expect(page.getByTestId("navigations")).toHaveText("42/10");
  });

  test("the jump dialog clamps a page past the end and ignores page 0", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=1000");
    const dialog: Locator = page.getByRole("dialog", { name: "Go to page" });

    await footer
      .getByRole("button", { name: "Go to a page in between" })
      .click();
    await dialog.getByLabel("Page number").fill("0");
    await page.keyboard.press("Enter");

    // Nothing to go to: the dialog stays, and nothing was asked for.
    await expect(dialog).toBeVisible();
    await expect(page.getByTestId("navigations")).toHaveText("");

    await dialog.getByLabel("Page number").fill("5000");
    await dialog
      .getByRole("button", { name: "Go to page", exact: true })
      .click();

    await expect(dialog).toBeHidden();
    await expect(currentPage(footer)).toHaveText("100");
    await expect(page.getByTestId("navigations")).toHaveText("100/10");
  });

  test("Escape and Cancel close the jump dialog without paging, and focus returns to the gap", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=1000&page=50");
    const dialog: Locator = page.getByRole("dialog", { name: "Go to page" });
    const laterGap: Locator = footer.getByTestId("pagination-ellipsis-end");

    // Opened from the keyboard, closed with Escape.
    await laterGap.focus();
    await page.keyboard.press("Enter");
    await expect(dialog).toBeVisible();
    await dialog.getByLabel("Page number").fill("7");
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(laterGap).toBeFocused();

    // Reopened, the box is empty again - what was typed did not stick.
    await laterGap.click();
    await expect(dialog.getByLabel("Page number")).toHaveValue("");
    await dialog.getByLabel("Page number").fill("7");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();

    await expect(currentPage(footer)).toHaveText("50");
    await expect(page.getByTestId("navigations")).toHaveText("");
  });
});

test.describe("rows per page", () => {
  test("a new page size goes back to page 1 with the new size", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=1000&page=7");
    const select: Locator = footer.getByLabel("Rows per page");
    const picker: Locator = footer.getByTestId(
      "pagination-items-on-page-select",
    );

    await expect(shownDropdownValue(picker)).toHaveText("10");
    await pickDropdownOption(page, select, "50");

    await expect(shownDropdownValue(picker)).toHaveText("50");
    await expect(currentPage(footer)).toHaveText("1");
    await expect(rows(page)).toHaveCount(50);
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 1-50 of 1,000 monitors",
    );
    // 1,000 rows at 50 a page: twenty pages, the last one on the bar.
    await expect(pageButton(footer, 20)).toBeVisible();
    await expect(page.getByTestId("navigations")).toHaveText("1/50");
  });

  test("a page size from a shared link is offered, selected and in order", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=1000&size=37");
    const select: Locator = footer.getByLabel("Rows per page");

    await expect(
      shownDropdownValue(footer.getByTestId("pagination-items-on-page-select")),
    ).toHaveText("37");

    const options: Array<number> = (
      await listDropdownOptions(page, select)
    ).map((text: string) => {
      return Number(text);
    });
    expect(options).toContain(37);
    expect(options).toContain(10);
    expect(options).toEqual(
      [...options].sort((a: number, b: number) => {
        return a - b;
      }),
    );
    expect(new Set(options).size).toBe(options.length);
    await expect(rows(page)).toHaveCount(37);
  });
});

test.describe("a frozen bar", () => {
  for (const state of ["loading", "disabled"]) {
    test(`while ${state}, no control can page but the current page stays marked`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const footer: Locator = await open(
        page,
        `total=1000&page=50&state=${state}`,
      );

      await expect(footer.getByLabel("Rows per page")).toBeDisabled();
      for (const button of await footer.getByRole("button").all()) {
        await expect(button).toBeDisabled();
      }
      await expect(currentPage(footer)).toHaveText("50");

      await expect(footer.getByTestId("pagination-summary")).toHaveText(
        state === "loading"
          ? "Loading..."
          : "Showing 491-500 of 1,000 monitors",
      );

      // A forced click on a dead gap, or on the page itself, opens nothing.
      await footer
        .getByTestId("pagination-ellipsis-end")
        .click({ force: true });
      await currentPage(footer).click({ force: true });
      await expect(page.getByRole("dialog")).toHaveCount(0);
      await expect(page.getByTestId("navigations")).toHaveText("");
    });
  }
});

/*
 * A page that could not be read froze the whole bar: whoever had jumped to it
 * had no way back to the pages that load.
 */
test.describe("a page that failed to load", () => {
  test("says nothing of rows it did not draw, and every other page is a click away", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=1000&page=50&state=error");

    await expect(footer.getByTestId("pagination-summary")).toHaveText("");
    await expect(pageList(footer)).toHaveText(["1", "…", "50", "…", "100"]);

    await pageButton(footer, 1).click();
    await expect(currentPage(footer)).toHaveText("1");
    await expect(page.getByTestId("navigations")).toHaveText("1/10");
  });
});

/*
 * #22017: a list of more than 10,000 rows is counted no further ("of
 * 10,000+"), and its bar fell back to the two arrows: no way back to the
 * first page, and none to a page far in.
 */
test.describe("a list counted up to its cap", () => {
  test("numbers its pages, with page 1 a click away and no last page claimed", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=12345&cap=10000");

    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 1-10 of 10,000+ monitors",
    );
    await expect(pageList(footer)).toHaveText(["1", "2", "3", "…"]);
    await expect(
      footer.getByRole("button", { name: "Go to a later page" }),
    ).toBeVisible();

    await page.goto("/?total=12345&cap=10000&page=57");
    await expect(pageList(footer)).toHaveText(["1", "…", "57", "…"]);

    await pageButton(footer, 1).click();
    await expect(rows(page).first()).toHaveText("Monitor 1");
    await expect(page.getByTestId("navigations")).toHaveText("1/10");
  });

  test("the dialog says there are more pages than were counted, and goes past the cap", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=12345&cap=10000&page=57");
    const dialog: Locator = goToPageDialog(page);

    await footer.getByRole("button", { name: "Go to a later page" }).click();
    await expect(dialog).toHaveAccessibleDescription(
      "This list has more than 1,000 pages. Enter the one you want to see.",
    );

    // No "1-1,000" in the box: page 1,200 is there as well.
    const input: Locator = dialog.getByLabel("Page number");
    await expect(input).not.toHaveAttribute("placeholder");
    await expect(input).not.toHaveAttribute("max");
    await expect(input).toHaveAccessibleDescription(
      "A number past the end opens the last page.",
    );

    await page.keyboard.type("1200");
    await page.keyboard.press("Enter");
    await expect(dialog).toBeHidden();
    await expect(rows(page).first()).toHaveText("Monitor 11991");
    await expect(page.getByTestId("navigations")).toHaveText("1200/10");
  });

  test("a number past the end opens the last page, which knows how long the list is", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=12345&cap=10000");

    await currentPage(footer).click();
    await page.keyboard.type("99999999");
    await page.keyboard.press("Enter");

    await expect(currentPage(footer)).toHaveText("1,235");
    await expect(rows(page)).toHaveCount(5);
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 12,341-12,345 of 12,345 monitors",
    );
    await expect(
      footer.getByRole("button", { name: "Go to next page" }),
    ).toBeDisabled();
  });
});

test.describe("a list whose total is unknown", () => {
  test("numbers the pages it knows of, and the summary never claims a total", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=25&hasMore=1");
    const next: Locator = footer.getByRole("button", {
      name: "Go to next page",
    });

    // The page after this one is there; whether more follow, nobody counted.
    await expect(pageList(footer)).toHaveText(["1", "2", "…"]);
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 1-10+ monitors",
    );

    await pageButton(footer, 2).click();
    await expect(pageList(footer)).toHaveText(["1", "2", "3", "…"]);
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 11-20+ monitors",
    );

    // The last page: what it shows, without the "+", and no way on.
    await next.click();
    await expect(currentPage(footer)).toHaveText("3");
    await expect(pageList(footer)).toHaveText(["1", "2", "3"]);
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 21-25 monitors",
    );
    await expect(next).toBeDisabled();
    await expect(rows(page)).toHaveCount(5);

    // And back to the first page in one click, from however far in.
    await pageButton(footer, 1).click();
    await expect(currentPage(footer)).toHaveText("1");
    await expect(page.getByTestId("navigations")).toHaveText("2/10 3/10 1/10");
  });

  test("any page can be typed, and one past the end opens the last", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=5000&hasMore=1");
    const dialog: Locator = goToPageDialog(page);

    await currentPage(footer).click();
    await expect(dialog).toHaveAccessibleDescription(
      "Enter the number of the page you want to see.",
    );
    await page.keyboard.type("57");
    await page.keyboard.press("Enter");
    // As a counted list draws page 57, less the last number: "1 … 57 … 240".
    await expect(pageList(footer)).toHaveText(["1", "…", "57", "…"]);

    await currentPage(footer).click();
    await page.keyboard.type("9000");
    await page.keyboard.press("Enter");
    await expect(currentPage(footer)).toHaveText("500");
    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Showing 4,991-5,000 monitors",
    );
  });
});

/*
 * A list read one page after another (session replays): a page is found from
 * the one before it, so its numbers are the way back and none can be typed.
 */
test.describe("a list read one page after another", () => {
  test("numbers its pages and asks for none by number", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(
      page,
      "total=5000&hasMore=1&page=4&sequential=1",
    );

    await expect(pageList(footer)).toHaveText(["1", "…", "4", "…"]);
    // The gaps stand for pages and are read out to nobody.
    await expect(footer.getByRole("button", { name: "…" })).toHaveCount(0);

    await currentPage(footer).click();
    await footer.getByTestId("pagination-ellipsis-end").click();
    await expect(goToPageDialog(page)).toHaveCount(0);

    await pageButton(footer, 1).click();
    await expect(currentPage(footer)).toHaveText("1");
    await expect(page.getByTestId("navigations")).toHaveText("1/10");
  });
});

test.describe("in the reader's language", () => {
  test("German names the pages, the gap and the dialog", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/?total=12345&cap=10000&page=57&lang=de");
    const footer: Locator = page.getByRole("navigation", {
      name: "Seitennavigation: Monitore",
    });

    await expect(footer.getByTestId("pagination-summary")).toHaveText(
      "Einträge 561-570 von 10.000+",
    );
    await currentPage(footer).click();

    const dialog: Locator = page.getByRole("dialog", {
      name: "Zu Seite springen",
    });
    await expect(dialog).toHaveAccessibleDescription(
      "Diese Liste hat mehr als 1.000 Seiten. Geben Sie die Seite ein, die Sie sehen möchten.",
    );
    await expect(
      dialog.getByTestId("pagination-go-to-last-page-hint"),
    ).toHaveText("Eine zu hohe Nummer öffnet die letzte Seite.");
  });

  test("Persian runs from the right: page 1 at the right end, the way on at the left", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.goto("/?total=12345&cap=10000&page=57&lang=fa");
    const footer: Locator = page.getByRole("navigation");

    await expect(currentPage(footer)).toBeVisible();

    const inReadingOrder: Array<number> = (
      await boxesInOneFrame(
        [
          "pagination-previous-button",
          "pagination-page-1",
          "pagination-ellipsis-start",
          "pagination-page-57",
          "pagination-ellipsis-end",
          "pagination-next-button",
        ].map((testId: string): Locator => {
          return footer.getByTestId(testId);
        }),
      )
    ).map((box: FrameBox): number => {
      return box.x;
    });

    expect(inReadingOrder).toEqual(
      [...inReadingOrder].sort((a: number, b: number) => {
        return b - a;
      }),
    );
  });

  // Persian has digits of its own; Arabic is written in Latin ones (#22216).
  for (const { language, lang, size, offered } of [
    {
      language: "Persian",
      lang: "fa",
      size: "۱۰",
      offered: ["۱۰", "۲۰", "۲۵", "۵۰", "۱۰۰"],
    },
    {
      language: "Arabic",
      lang: "ar",
      size: "10",
      offered: ["10", "20", "25", "50", "100"],
    },
  ]) {
    test(`${language} writes the page sizes in the digits of the counts beside them`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.goto(`/?total=43&lang=${lang}`);
      const footer: Locator = page.getByRole("navigation");

      await expect(footer.getByTestId("pagination-summary")).toContainText(
        size,
      );
      await expect(
        shownDropdownValue(
          footer.getByTestId("pagination-items-on-page-select"),
        ),
      ).toHaveText(size);
      expect(
        await listDropdownOptions(page, footer.getByRole("combobox")),
      ).toEqual(offered);
    });
  }
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 375, height: 760 } });

  test("the page list gives way to one indicator, which opens the jump dialog", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=1000&page=3");

    await expect(footer.getByTestId("pagination-page-1")).toBeHidden();
    await expect(footer.getByTestId("pagination-ellipsis-end")).toBeHidden();

    const indicator: Locator = footer.getByTestId(
      "pagination-current-page-indicator",
    );
    await expect(indicator).toBeVisible();
    await expect(indicator).toHaveText("Page 3 of 100");
    await expect(indicator).toHaveAttribute("aria-haspopup", "dialog");

    await indicator.click();
    const dialog: Locator = page.getByRole("dialog", { name: "Go to page" });
    await expect(dialog).toBeVisible();
    await page.keyboard.type("80");
    await page.keyboard.press("Enter");

    await expect(dialog).toBeHidden();
    await expect(indicator).toHaveText("Page 80 of 100");
    await expect(page.getByTestId("navigations")).toHaveText("80/10");

    // The arrows stay, and stay usable.
    await footer.getByRole("button", { name: "Go to next page" }).click();
    await expect(indicator).toHaveText("Page 81 of 100");
  });

  test("a list nobody has counted to its end opens it too", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const query of [
      "total=12345&cap=10000&page=57",
      "total=5000&hasMore=1&page=57",
    ]) {
      const footer: Locator = await open(page, query);
      const indicator: Locator = footer.getByTestId(
        "pagination-current-page-indicator",
      );

      await expect(indicator).toHaveText("Page 57");
      await indicator.click();
      await page.keyboard.type("1");
      await page.keyboard.press("Enter");

      await expect(indicator).toHaveText("Page 1");
      await expect(page.getByTestId("navigations")).toHaveText("1/10");
      await expectNoSidewaysScroll(page);
    }
  });

  test("a list of one page shows plain text, not a button", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=5");
    const indicator: Locator = footer.getByTestId(
      "pagination-current-page-indicator",
    );

    await expect(indicator).toHaveText("Page 1 of 1");
    await expect(
      footer.getByRole("button", { name: "Page 1 of 1" }),
    ).toHaveCount(0);

    // Nothing on the bar spills past the screen.
    await expectNoSidewaysScroll(page);
  });
});

type SizeOfFunction = (
  control: Locator,
) => Promise<{ width: number; height: number }>;

const sizeOf: SizeOfFunction = async (
  control: Locator,
): Promise<{ width: number; height: number }> => {
  const box: { width: number; height: number } | null =
    await control.boundingBox();

  expect(box).not.toBeNull();

  return { width: box!.width, height: box!.height };
};

/*
 * #9136: the bar's controls were 28px (24px compact) under a thumb too. A
 * touch screen is a coarse pointer, and there every control is 44px tall
 * and the arrows 44px wide, WCAG 2.2's comfortable target. A mouse keeps
 * the compact bar (the desktop tests above).
 */
test.describe("under a finger", () => {
  test.use({
    viewport: { width: 390, height: 844 },
    hasTouch: true,
    isMobile: true,
  });

  test("the arrows, the page indicator and the rows select are 44px targets", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=1000&page=3");

    expect(
      await page.evaluate(() => {
        return window.matchMedia("(pointer: coarse)").matches;
      }),
    ).toBe(true);

    for (const control of [
      footer.getByRole("button", { name: "Go to previous page" }),
      footer.getByRole("button", { name: "Go to next page" }),
      footer.getByTestId("pagination-current-page-indicator"),
    ]) {
      const size: { width: number; height: number } = await sizeOf(control);

      expect(size.height).toBeGreaterThanOrEqual(44);
      expect(size.width).toBeGreaterThanOrEqual(44);
    }

    expect(
      (
        await sizeOf(
          dropdownControl(
            footer.getByTestId("pagination-items-on-page-select"),
          ),
        )
      ).height,
    ).toBeGreaterThanOrEqual(44);

    // A tap on the next arrow still turns the page.
    await footer.getByRole("button", { name: "Go to next page" }).tap();
    await expect(page.getByTestId("navigations")).toHaveText("4/10");

    // The bigger bar still fits a phone.
    await expectNoSidewaysScroll(page);
  });
});

test.describe("with a mouse", () => {
  test("the bar keeps its compact 28px controls", async ({
    page,
  }: {
    page: Page;
  }) => {
    const footer: Locator = await open(page, "total=23");

    expect(
      (await sizeOf(footer.getByRole("button", { name: "Go to next page" })))
        .height,
    ).toBe(28);
  });
});
