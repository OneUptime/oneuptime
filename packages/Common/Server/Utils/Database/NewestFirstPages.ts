/*
 * EVERY ROW OF A WINDOW, NEWEST FIRST, A PAGE AT A TIME.
 *
 * What a list of records sorted by createdAt descending, then _id - the
 * order OneUptime lists them in - reads when it must see every one of
 * them (a workspace summary of a week of alerts) without holding them all:
 * a page, then the next one before it, each with a LIMIT, each found from
 * where the last ended (keyset), so a page costs the same at the end of a
 * long window as at its start - never OFFSET, which reads every row it
 * skips again.
 *
 * Where a page ended is a millisecond: Postgres keeps createdAt to the
 * microsecond, and JavaScript reads it to the millisecond, cut down (so a
 * row's millisecond is never after its microsecond). The next page asks for
 * the rows created before the end of the millisecond its last row was
 * created in - the rest of that millisecond included - and leaves out
 * those of that millisecond already read, kept by id. Rows created in the
 * same millisecond (or the very same microsecond, by one transaction) are
 * read once each and none is passed over, however many there are; only
 * they are kept between pages.
 */

export interface NewestFirstRow {
  _id?: unknown;
  createdAt?: Date | undefined;
}

export interface NewestFirstPageRead {
  /*
   * Rows created before this (exclusive) - all of the window when null -
   * newest first, at most `limit` of them.
   */
  before: Date | null;
  limit: number;
}

export default class NewestFirstPages {
  /*
   * Calls `onPage` with every row `readPage` reads, newest first, once each,
   * a page of at most `pageSize` at a time; stops early when it returns
   * false. Returns how many rows it was given.
   */
  public static async forEach<TRow extends NewestFirstRow>(data: {
    pageSize: number;
    readPage: (read: NewestFirstPageRead) => Promise<Array<TRow>>;
    onPage: (rows: Array<TRow>) => Promise<void | boolean>;
  }): Promise<number> {
    const pageSize: number = Math.max(1, Math.floor(data.pageSize));

    // The millisecond the last page ended in, and its rows already read.
    let boundary: number | null = null;
    let readInBoundary: Set<string> = new Set<string>();
    let given: number = 0;

    while (true) {
      const limit: number = pageSize + readInBoundary.size;

      const rows: Array<TRow> = await data.readPage({
        before: boundary === null ? null : new Date(boundary + 1),
        limit: limit,
      });

      const fresh: Array<TRow> = [];

      for (const row of rows) {
        if (!readInBoundary.has(NewestFirstPages.idOf(row))) {
          fresh.push(row);
        }
      }

      if (fresh.length > 0) {
        given += fresh.length;

        if ((await data.onPage(fresh)) === false) {
          break;
        }
      }

      // A short page is the last; a page with nothing new could only repeat.
      if (rows.length < limit || fresh.length === 0) {
        break;
      }

      const lastCreatedAt: Date | undefined = rows[rows.length - 1]!.createdAt;

      if (!lastCreatedAt) {
        throw new Error(
          "A page of rows read newest first has a row without its createdAt: select createdAt to read the next page.",
        );
      }

      const lastMillisecond: number = lastCreatedAt.getTime();

      if (lastMillisecond !== boundary) {
        boundary = lastMillisecond;
        readInBoundary = new Set<string>();
      }

      for (const row of fresh) {
        if (row.createdAt?.getTime() === lastMillisecond) {
          readInBoundary.add(NewestFirstPages.idOf(row));
        }
      }
    }

    return given;
  }

  private static idOf(row: NewestFirstRow): string {
    return String(row._id || "").toLowerCase();
  }
}
