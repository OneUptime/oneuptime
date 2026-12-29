import PaginationUtil, {
  DefaultItemsOnPageOptions,
  DefaultMaxVisiblePages,
  ItemRange,
  ListPage,
  PageWindowItem,
} from "../../../UI/Components/Pagination/PaginationUtil";
import { describe, expect, it } from "@jest/globals";

describe("PaginationUtil", () => {
  describe("getTotalPageCount", () => {
    it("counts a list that divides evenly", () => {
      expect(PaginationUtil.getTotalPageCount(20, 10)).toBe(2);
      expect(PaginationUtil.getTotalPageCount(100, 10)).toBe(10);
      expect(PaginationUtil.getTotalPageCount(50, 25)).toBe(2);
    });

    it("gives the remainder its own page", () => {
      expect(PaginationUtil.getTotalPageCount(21, 10)).toBe(3);
      expect(PaginationUtil.getTotalPageCount(19, 10)).toBe(2);
      expect(PaginationUtil.getTotalPageCount(1, 10)).toBe(1);
    });

    it("never reports fewer than one page", () => {
      expect(PaginationUtil.getTotalPageCount(0, 10)).toBe(1);
      expect(PaginationUtil.getTotalPageCount(-5, 10)).toBe(1);
    });

    /*
     * The old implementation added a page whenever the count divided evenly,
     * so a 20-row list with 10 rows on a page offered a page 3 that could
     * only ever render empty.
     */
    it("does not offer an empty page past the end of an even split", () => {
      expect(PaginationUtil.getTotalPageCount(20, 10)).not.toBe(3);
      expect(PaginationUtil.getTotalPageCount(1000, 100)).toBe(10);
    });

    it("survives a nonsense page size", () => {
      expect(PaginationUtil.getTotalPageCount(20, 0)).toBe(20);
      expect(PaginationUtil.getTotalPageCount(20, -10)).toBe(20);
      expect(PaginationUtil.getTotalPageCount(20, NaN)).toBe(20);
    });

    it("handles a very large list", () => {
      expect(PaginationUtil.getTotalPageCount(1_000_000, 10)).toBe(100_000);
    });
  });

  describe("clampPageNumber", () => {
    it("leaves a page that exists alone", () => {
      expect(PaginationUtil.clampPageNumber(3, 10)).toBe(3);
      expect(PaginationUtil.clampPageNumber(1, 10)).toBe(1);
      expect(PaginationUtil.clampPageNumber(10, 10)).toBe(10);
    });

    it("pulls a page past the end back to the last page", () => {
      expect(PaginationUtil.clampPageNumber(11, 10)).toBe(10);
      expect(PaginationUtil.clampPageNumber(9_999, 10)).toBe(10);
    });

    it("pulls a page before the start back to page one", () => {
      expect(PaginationUtil.clampPageNumber(0, 10)).toBe(1);
      expect(PaginationUtil.clampPageNumber(-4, 10)).toBe(1);
    });

    it("floors a fractional page", () => {
      expect(PaginationUtil.clampPageNumber(3.9, 10)).toBe(3);
    });

    it("falls back to page one for a value that is not a number", () => {
      expect(PaginationUtil.clampPageNumber(NaN, 10)).toBe(1);
    });
  });

  describe("getPageWindow", () => {
    it("lists every page when they all fit", () => {
      expect(PaginationUtil.getPageWindow(1, 5)).toEqual([1, 2, 3, 4, 5]);
      expect(PaginationUtil.getPageWindow(4, 5)).toEqual([1, 2, 3, 4, 5]);
      expect(PaginationUtil.getPageWindow(2, 3)).toEqual([1, 2, 3]);
    });

    it("lists a single page", () => {
      expect(PaginationUtil.getPageWindow(1, 1)).toEqual([1]);
    });

    it("collapses only the tail while near the start", () => {
      expect(PaginationUtil.getPageWindow(1, 20)).toEqual([
        1,
        2,
        3,
        "ellipsis-end",
        20,
      ]);
      expect(PaginationUtil.getPageWindow(3, 20)).toEqual([
        1,
        2,
        3,
        "ellipsis-end",
        20,
      ]);
    });

    it("collapses only the head while near the end", () => {
      expect(PaginationUtil.getPageWindow(20, 20)).toEqual([
        1,
        "ellipsis-start",
        18,
        19,
        20,
      ]);
      expect(PaginationUtil.getPageWindow(18, 20)).toEqual([
        1,
        "ellipsis-start",
        18,
        19,
        20,
      ]);
    });

    it("collapses both sides in the middle of a long list", () => {
      expect(PaginationUtil.getPageWindow(10, 20)).toEqual([
        1,
        "ellipsis-start",
        10,
        "ellipsis-end",
        20,
      ]);
    });

    /*
     * Five slots is the whole list: where you are, both ends, and a gap on
     * either side standing in for everything else.
     */
    it("spends its slots on the ends and the current page", () => {
      expect(PaginationUtil.getPageWindow(500, 1000)).toEqual([
        1,
        "ellipsis-start",
        500,
        "ellipsis-end",
        1000,
      ]);
    });

    it("always keeps the first and last page reachable in one click", () => {
      for (let page: number = 1; page <= 40; page++) {
        const window: Array<PageWindowItem> = PaginationUtil.getPageWindow(
          page,
          40,
        );

        expect(window[0]).toBe(1);
        expect(window[window.length - 1]).toBe(40);
      }
    });

    it("always contains the current page", () => {
      for (let page: number = 1; page <= 40; page++) {
        expect(PaginationUtil.getPageWindow(page, 40)).toContain(page);
      }
    });

    it("keeps a constant width on a long list", () => {
      for (let page: number = 1; page <= 40; page++) {
        expect(PaginationUtil.getPageWindow(page, 40)).toHaveLength(
          DefaultMaxVisiblePages,
        );
      }
    });

    it("never repeats a page and keeps them ascending", () => {
      for (let page: number = 1; page <= 40; page++) {
        const pageNumbers: Array<number> = PaginationUtil.getPageWindow(
          page,
          40,
        ).filter((item: PageWindowItem) => {
          return typeof item === "number";
        }) as Array<number>;

        expect(new Set(pageNumbers).size).toBe(pageNumbers.length);
        expect(
          [...pageNumbers].sort((a: number, b: number) => {
            return a - b;
          }),
        ).toEqual(pageNumbers);
      }
    });

    /*
     * An ellipsis that hides nothing is a lie - if it sits between pages 1
     * and 3 the reader is told pages were collapsed when only page 2 was.
     */
    it("only draws an ellipsis where at least two pages are hidden", () => {
      for (let page: number = 1; page <= 40; page++) {
        const window: Array<PageWindowItem> = PaginationUtil.getPageWindow(
          page,
          40,
        );

        window.forEach((item: PageWindowItem, index: number) => {
          if (typeof item === "number") {
            return;
          }

          const before: PageWindowItem | undefined = window[index - 1];
          const after: PageWindowItem | undefined = window[index + 1];

          expect(typeof before).toBe("number");
          expect(typeof after).toBe("number");
          expect((after as number) - (before as number)).toBeGreaterThan(2);
        });
      }
    });

    it("clamps a current page that is out of range", () => {
      expect(PaginationUtil.getPageWindow(999, 20)).toEqual(
        PaginationUtil.getPageWindow(20, 20),
      );
      expect(PaginationUtil.getPageWindow(0, 20)).toEqual(
        PaginationUtil.getPageWindow(1, 20),
      );
    });

    it("honours a wider window", () => {
      expect(PaginationUtil.getPageWindow(10, 20, 9)).toEqual([
        1,
        "ellipsis-start",
        8,
        9,
        10,
        11,
        12,
        "ellipsis-end",
        20,
      ]);
    });

    it("refuses a window too small to hold a collapsed list", () => {
      expect(PaginationUtil.getPageWindow(10, 20, 2)).toEqual([
        1,
        "ellipsis-start",
        10,
        "ellipsis-end",
        20,
      ]);
    });

    it("handles a page count of zero as a single page", () => {
      expect(PaginationUtil.getPageWindow(1, 0)).toEqual([1]);
    });
  });

  /*
   * A list knows its length in one of three ways: it was counted, it was
   * counted to a cap ("10,000+"), or nobody counted it and it only says
   * whether more rows follow the page.
   */
  describe("getPageCount", () => {
    const counted: ListPage = {
      currentPageNumber: 3,
      itemsOnPage: 10,
      totalItemsCount: 240,
    };

    it("is the count's own for a list that was counted", () => {
      expect(PaginationUtil.getPageCount(counted)).toBe(24);
      expect(
        PaginationUtil.getPageCount({ ...counted, totalItemsCount: 241 }),
      ).toBe(25);
      expect(
        PaginationUtil.getPageCount({
          ...counted,
          currentPageNumber: 1,
          totalItemsCount: 0,
        }),
      ).toBe(1);
    });

    it("is not known where the count stopped at its cap", () => {
      expect(
        PaginationUtil.getPageCount({
          ...counted,
          totalItemsCount: 10_000,
          hasMore: true,
          isCountCapped: true,
        }),
      ).toBeUndefined();
    });

    it("is not known while more rows follow", () => {
      expect(
        PaginationUtil.getPageCount({
          ...counted,
          totalItemsCount: 31,
          itemsOnCurrentPage: 10,
          hasMore: true,
        }),
      ).toBeUndefined();
    });

    it("is the page that no rows follow", () => {
      expect(
        PaginationUtil.getPageCount({
          ...counted,
          totalItemsCount: 24,
          itemsOnCurrentPage: 4,
          hasMore: false,
        }),
      ).toBe(3);
      expect(
        PaginationUtil.getPageCount({
          currentPageNumber: 1,
          itemsOnPage: 10,
          totalItemsCount: 0,
          itemsOnCurrentPage: 0,
          hasMore: false,
        }),
      ).toBe(1);
    });

    /*
     * A later page without rows: it lies past the end, or the list was opened
     * on it (?page=57) and has not answered yet. "Page 57 of 1" would be
     * wrong of both.
     */
    it("is not known from a later page that has no rows", () => {
      expect(
        PaginationUtil.getPageCount({
          currentPageNumber: 57,
          itemsOnPage: 10,
          totalItemsCount: 0,
        }),
      ).toBeUndefined();
      expect(
        PaginationUtil.getPageCount({
          currentPageNumber: 57,
          itemsOnPage: 10,
          totalItemsCount: 560,
          itemsOnCurrentPage: 0,
          hasMore: false,
        }),
      ).toBeUndefined();
    });
  });

  describe("getCountedPageCount", () => {
    it("counts the pages a capped count fills", () => {
      const pagesOf: (
        totalItemsCount: number,
        itemsOnPage: number,
      ) => number = (totalItemsCount: number, itemsOnPage: number): number => {
        return PaginationUtil.getCountedPageCount({
          totalItemsCount: totalItemsCount,
          itemsOnPage: itemsOnPage,
        });
      };

      expect(pagesOf(10_000, 10)).toBe(1000);
      expect(pagesOf(10_000, 25)).toBe(400);
      // The rest of the page after them was not counted.
      expect(pagesOf(10_000, 30)).toBe(333);
      expect(pagesOf(0, 10)).toBe(0);
    });
  });

  describe("getMaxPageNumber", () => {
    it.each([1, 10, 25, 37, 100, 1000, 0, NaN])(
      "keeps the rows to skip a whole number, %d to a page",
      (itemsOnPage: number) => {
        const max: number = PaginationUtil.getMaxPageNumber(itemsOnPage);

        expect(max).toBeGreaterThan(1_000_000_000);
        expect(Number.isSafeInteger(max * (itemsOnPage || 1))).toBe(true);
      },
    );
  });

  /*
   * The page a list shows instead of one past its end. The server answers it
   * with no rows and the list's count.
   */
  describe("getPageBeforeEmptyPage", () => {
    const empty: {
      currentPageNumber: number;
      itemsOnPage: number;
      itemsOnCurrentPage: number;
      totalItemsCount: number;
    } = {
      currentPageNumber: 5000,
      itemsOnPage: 10,
      itemsOnCurrentPage: 0,
      totalItemsCount: 240,
    };

    it("is the last page with rows, in one step", () => {
      expect(PaginationUtil.getPageBeforeEmptyPage(empty)).toBe(24);
      expect(
        PaginationUtil.getPageBeforeEmptyPage({
          ...empty,
          totalItemsCount: 241,
        }),
      ).toBe(25);
      expect(
        PaginationUtil.getPageBeforeEmptyPage({
          ...empty,
          currentPageNumber: 25,
        }),
      ).toBe(24);
    });

    it("is the first page of a list that has nothing left", () => {
      expect(
        PaginationUtil.getPageBeforeEmptyPage({ ...empty, totalItemsCount: 0 }),
      ).toBe(1);
    });

    it("is none for a page that has rows", () => {
      expect(
        PaginationUtil.getPageBeforeEmptyPage({
          ...empty,
          currentPageNumber: 24,
          itemsOnCurrentPage: 1,
        }),
      ).toBeUndefined();
    });

    it("is none for the first page: that is how an empty list reads", () => {
      expect(
        PaginationUtil.getPageBeforeEmptyPage({
          ...empty,
          currentPageNumber: 1,
          totalItemsCount: 0,
        }),
      ).toBeUndefined();
      // Rows that came between the count and the read: read once more, later.
      expect(
        PaginationUtil.getPageBeforeEmptyPage({
          ...empty,
          currentPageNumber: 1,
        }),
      ).toBeUndefined();
    });

    /*
     * Rows deleted between the read and the count, or an endpoint that counts
     * more than it lists: a list that asked for the same page again would ask
     * for ever.
     */
    it("always steps back, whatever the count says", () => {
      for (const totalItemsCount of [50_000, 60_000, 10_000_000]) {
        expect(
          PaginationUtil.getPageBeforeEmptyPage({
            ...empty,
            totalItemsCount: totalItemsCount,
          }),
        ).toBe(4999);
      }
    });
  });

  describe("getOpenEndedPageWindow", () => {
    const windowOf: (
      currentPageNumber: number,
      more?: Partial<ListPage>,
    ) => Array<PageWindowItem> = (
      currentPageNumber: number,
      more?: Partial<ListPage>,
    ): Array<PageWindowItem> => {
      return PaginationUtil.getOpenEndedPageWindow({
        currentPageNumber: currentPageNumber,
        itemsOnPage: 10,
        totalItemsCount: currentPageNumber * 10 + 1,
        hasMore: true,
        ...more,
      });
    };

    it("numbers the page it is on, the first and the next", () => {
      expect(windowOf(1)).toEqual([1, 2, "ellipsis-end"]);
      expect(windowOf(2)).toEqual([1, 2, 3, "ellipsis-end"]);
      expect(windowOf(3)).toEqual([1, 2, 3, "ellipsis-end"]);
      expect(windowOf(4)).toEqual([1, "ellipsis-start", 4, "ellipsis-end"]);
      expect(windowOf(5000)).toEqual([
        1,
        "ellipsis-start",
        5000,
        "ellipsis-end",
      ]);
    });

    it("numbers the pages a capped count knows of", () => {
      const capped: Partial<ListPage> = {
        totalItemsCount: 10_000,
        isCountCapped: true,
      };

      expect(windowOf(1, capped)).toEqual([1, 2, 3, "ellipsis-end"]);
      expect(windowOf(57, capped)).toEqual([
        1,
        "ellipsis-start",
        57,
        "ellipsis-end",
      ]);
      // One page of a hundred counted, and a row more: the second exists too.
      expect(
        windowOf(1, { ...capped, totalItemsCount: 100, itemsOnPage: 100 }),
      ).toEqual([1, 2, "ellipsis-end"]);
    });

    it("promises nothing after a page it knows nothing of", () => {
      for (const more of [{ hasMore: false }, { hasMore: undefined }]) {
        expect(windowOf(2, more)).toEqual([1, 2]);
        expect(windowOf(57, more)).toEqual([1, "ellipsis-start", 57]);
      }
    });

    /*
     * The same bar, less its last number: a list does not jump about when the
     * count comes in after the rows (the logs explorer) or stops at its cap.
     */
    it("is the bar of a list that was counted, less its last page", () => {
      for (const currentPageNumber of [1, 2, 3, 4, 10, 57, 900]) {
        const counted: Array<PageWindowItem> = PaginationUtil.getPageWindow(
          currentPageNumber,
          100_000,
        );

        expect(
          windowOf(currentPageNumber, {
            totalItemsCount: 10_000,
            isCountCapped: true,
          }),
        ).toEqual(counted.slice(0, -1));
      }
    });

    it("draws only pages that are known to exist", () => {
      for (let page: number = 1; page <= 40; page++) {
        const numbers: Array<number> = windowOf(page).filter(
          (item: PageWindowItem): item is number => {
            return typeof item === "number";
          },
        );

        expect(Math.max(...numbers)).toBeLessThanOrEqual(page + 1);
        expect(numbers).toContain(1);
        expect(numbers).toContain(page);
      }
    });

    it("honours a wider window", () => {
      expect(
        PaginationUtil.getOpenEndedPageWindow(
          {
            currentPageNumber: 57,
            itemsOnPage: 10,
            totalItemsCount: 571,
            hasMore: true,
          },
          7,
        ),
      ).toEqual([1, "ellipsis-start", 56, 57, 58, "ellipsis-end"]);
    });
  });

  describe("getItemRange", () => {
    it("prints the first page of a full list", () => {
      const range: ItemRange = PaginationUtil.getItemRange({
        currentPageNumber: 1,
        itemsOnPage: 10,
        totalItemsCount: 240,
      });

      expect(range).toEqual({
        firstItemNumber: 1,
        lastItemNumber: 10,
        isEmpty: false,
      });
    });

    it("offsets the range by the pages already passed", () => {
      const range: ItemRange = PaginationUtil.getItemRange({
        currentPageNumber: 3,
        itemsOnPage: 25,
        totalItemsCount: 240,
      });

      expect(range.firstItemNumber).toBe(51);
      expect(range.lastItemNumber).toBe(75);
    });

    /*
     * The old label multiplied the page number by the page size, so the last
     * page of a 19-row list read "Showing 11 to 20".
     */
    it("stops the last page at the last row that exists", () => {
      const range: ItemRange = PaginationUtil.getItemRange({
        currentPageNumber: 2,
        itemsOnPage: 10,
        totalItemsCount: 19,
      });

      expect(range.lastItemNumber).toBe(19);
    });

    it("reports an empty list as empty", () => {
      expect(
        PaginationUtil.getItemRange({
          currentPageNumber: 1,
          itemsOnPage: 10,
          totalItemsCount: 0,
        }).isEmpty,
      ).toBe(true);
    });

    it("reports a page past the end of the list as empty", () => {
      expect(
        PaginationUtil.getItemRange({
          currentPageNumber: 5,
          itemsOnPage: 10,
          totalItemsCount: 19,
        }).isEmpty,
      ).toBe(true);
    });

    it("clamps to the rows the page actually rendered", () => {
      const range: ItemRange = PaginationUtil.getItemRange({
        currentPageNumber: 1,
        itemsOnPage: 10,
        totalItemsCount: 11,
        itemsOnCurrentPage: 10,
      });

      expect(range.lastItemNumber).toBe(10);
    });

    it("ignores a rendered row count larger than the count proves", () => {
      const range: ItemRange = PaginationUtil.getItemRange({
        currentPageNumber: 2,
        itemsOnPage: 10,
        totalItemsCount: 13,
        itemsOnCurrentPage: 10,
      });

      expect(range.lastItemNumber).toBe(13);
    });

    it("treats a page that rendered nothing as empty", () => {
      expect(
        PaginationUtil.getItemRange({
          currentPageNumber: 2,
          itemsOnPage: 10,
          totalItemsCount: 30,
          itemsOnCurrentPage: 0,
        }).isEmpty,
      ).toBe(true);
    });

    /*
     * While the page a reader jumped to loads, a list that never counts still
     * holds the bound of the page they left: 21 rows, on page 57. The rows it
     * draws are what the reader sees.
     */
    it("takes the rows on a page that nobody counted as they are drawn", () => {
      const jumped: ListPage = {
        currentPageNumber: 57,
        itemsOnPage: 10,
        totalItemsCount: 21,
        itemsOnCurrentPage: 10,
        hasMore: true,
      };

      expect(PaginationUtil.getItemRange(jumped)).toEqual({
        firstItemNumber: 561,
        lastItemNumber: 570,
        isEmpty: false,
      });
      expect(
        PaginationUtil.getItemRange({
          ...jumped,
          itemsOnCurrentPage: 0,
          hasMore: false,
        }).isEmpty,
      ).toBe(true);
      // A capped count is a count: it proves what it says.
      expect(
        PaginationUtil.getItemRange({
          ...jumped,
          totalItemsCount: 10_000,
          isCountCapped: true,
        }).lastItemNumber,
      ).toBe(570);
    });

    it("treats a nonsense page size as one row to a page", () => {
      const range: ItemRange = PaginationUtil.getItemRange({
        currentPageNumber: 1,
        itemsOnPage: 0,
        totalItemsCount: 5,
      });

      expect(range.firstItemNumber).toBe(1);
      expect(range.lastItemNumber).toBe(1);
    });

    it("never reports more rows than fit on a page", () => {
      const range: ItemRange = PaginationUtil.getItemRange({
        currentPageNumber: 1,
        itemsOnPage: 10,
        totalItemsCount: 1_000_000,
      });

      expect(range.lastItemNumber).toBe(10);
    });
  });

  describe("getItemsOnPageOptions", () => {
    it("offers the defaults when the page size is one of them", () => {
      expect(PaginationUtil.getItemsOnPageOptions(10)).toEqual(
        DefaultItemsOnPageOptions,
      );
    });

    /*
     * A shared link can carry any page size, and a select whose value is not
     * in its option list silently renders as the first option instead.
     */
    it("adds the page size in use when it is not a default", () => {
      expect(PaginationUtil.getItemsOnPageOptions(37)).toEqual([
        10, 20, 25, 37, 50, 100,
      ]);
    });

    it("keeps the list sorted when the page size is the largest", () => {
      expect(PaginationUtil.getItemsOnPageOptions(1000)).toEqual([
        10, 20, 25, 50, 100, 1000,
      ]);
    });

    it("honours a caller's own option list", () => {
      expect(PaginationUtil.getItemsOnPageOptions(50, [50, 100, 250])).toEqual([
        50, 100, 250,
      ]);
    });

    it("drops duplicate and meaningless options", () => {
      expect(
        PaginationUtil.getItemsOnPageOptions(10, [10, 10, 0, -5, 20]),
      ).toEqual([10, 20]);
    });

    it("ignores a page size that is not a usable number", () => {
      expect(PaginationUtil.getItemsOnPageOptions(0)).toEqual(
        DefaultItemsOnPageOptions,
      );
      expect(PaginationUtil.getItemsOnPageOptions(NaN)).toEqual(
        DefaultItemsOnPageOptions,
      );
    });

    it("does not mutate the caller's option list", () => {
      const options: Array<number> = [100, 10];
      PaginationUtil.getItemsOnPageOptions(50, options);
      expect(options).toEqual([100, 10]);
    });
  });
});
