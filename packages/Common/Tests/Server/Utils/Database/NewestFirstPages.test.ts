import NewestFirstPages, {
  NewestFirstPageRead,
} from "../../../../Server/Utils/Database/NewestFirstPages";
import { describe, expect, test } from "@jest/globals";

/*
 * EVERY ROW, NEWEST FIRST, A PAGE AT A TIME (#12328).
 *
 * The table below keeps each row's createdAt to the microsecond, as
 * Postgres does, sorts newest first then by id, as a read of OneUptime's
 * records does, and hands createdAt back to the millisecond, cut down, as
 * JavaScript reads it. Rows created in one millisecond, or in the very same
 * microsecond, must neither be passed over nor read twice, however the
 * pages fall.
 */

interface TableRow {
  id: string;
  micros: number;
}

interface ReadRow {
  _id: string;
  createdAt: Date | undefined;
}

class Table {
  public rows: Array<TableRow>;
  public reads: Array<NewestFirstPageRead> = [];

  public constructor(rows: Array<TableRow>) {
    this.rows = rows;
  }

  public newestFirst(): Array<TableRow> {
    return [...this.rows].sort((a: TableRow, b: TableRow): number => {
      return b.micros - a.micros || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
    });
  }

  public async read(read: NewestFirstPageRead): Promise<Array<ReadRow>> {
    this.reads.push(read);

    return this.newestFirst()
      .filter((row: TableRow): boolean => {
        return (
          read.before === null || row.micros < read.before.getTime() * 1000
        );
      })
      .slice(0, read.limit)
      .map((row: TableRow): ReadRow => {
        return {
          _id: row.id,
          createdAt: new Date(Math.floor(row.micros / 1000)),
        };
      });
  }
}

const MS: number = 1000;

function row(
  id: string,
  millisecond: number,
  microsecond: number = 0,
): TableRow {
  return { id: id, micros: millisecond * MS + microsecond };
}

// Rows in their own millisecond, several to a millisecond, several to a microsecond.
function mixedTable(): Table {
  return new Table([
    row("a01", 10_000),
    row("a02", 9_000, 999),
    row("a03", 9_000, 999),
    row("a04", 9_000, 1),
    row("a05", 9_000, 0),
    row("a06", 8_999, 999),
    row("a07", 8_000, 500),
    row("a08", 8_000, 500),
    row("a09", 8_000, 500),
    row("a10", 8_000, 500),
    row("a11", 8_000, 499),
    row("a12", 8_000, 0),
    row("a13", 8_000, 0),
    row("a14", 7_000),
    row("a15", 6_000, 250),
    row("a16", 6_000, 750),
    row("a17", 5_000),
    row("a18", 4_999, 999),
    row("a19", 4_998),
    row("a20", 1_000),
  ]);
}

async function readAll(
  table: Table,
  pageSize: number,
): Promise<{ pages: Array<Array<string>>; given: number }> {
  const pages: Array<Array<string>> = [];

  const given: number = await NewestFirstPages.forEach<ReadRow>({
    pageSize: pageSize,
    readPage: (read: NewestFirstPageRead) => {
      return table.read(read);
    },
    onPage: async (rows: Array<ReadRow>): Promise<void> => {
      pages.push(
        rows.map((readRow: ReadRow): string => {
          return readRow._id;
        }),
      );
    },
  });

  return { pages, given };
}

function idsOf(rows: Array<TableRow>): Array<string> {
  return rows.map((tableRow: TableRow): string => {
    return tableRow.id;
  });
}

describe("NewestFirstPages", () => {
  test.each([1, 2, 3, 4, 5, 6, 7, 8, 19, 20, 21, 100])(
    "%i rows a page: every row once, in the order one read of them all gives",
    async (pageSize: number) => {
      const table: Table = mixedTable();
      const { pages, given } = await readAll(table, pageSize);

      expect(pages.flat()).toEqual(idsOf(table.newestFirst()));
      expect(given).toBe(20);

      for (const page of pages) {
        expect(page.length).toBeGreaterThan(0);
        expect(page.length).toBeLessThanOrEqual(pageSize);
      }

      // Each read: a page, and the rows of its millisecond already read - 8,000 has seven.
      for (const read of table.reads) {
        expect(read.limit).toBeGreaterThanOrEqual(pageSize);
        expect(read.limit).toBeLessThanOrEqual(pageSize + 7);
      }
    },
  );

  test("the next page is read from the end of the millisecond the last one ended in", async () => {
    const table: Table = mixedTable();

    await readAll(table, 3);

    expect(
      table.reads.map((read: NewestFirstPageRead) => {
        return { before: read.before?.getTime() ?? null, limit: read.limit };
      }),
    ).toEqual([
      // a01, a02, a03: the last two in 9,000's 999th microsecond.
      { before: null, limit: 3 },
      // All of 9,000 but a02 and a03: a04, a05, a06.
      { before: 9_001, limit: 5 },
      // From 8,999 on, but a06: a07, a08, a09.
      { before: 9_000, limit: 4 },
      // All of 8,000 but those three: a10, a11, a12.
      { before: 8_001, limit: 6 },
      // a10, a11 and a12 read: a13, a14, a16 (a microsecond after a15).
      { before: 8_001, limit: 9 },
      // From 6,000 on, but a16: a15, a17, a18.
      { before: 6_001, limit: 4 },
      // From 4,999 on, but a18: a19, a20, and no more.
      { before: 5_000, limit: 4 },
    ]);
  });

  test("a millisecond with more rows than a page is read whole, a page at a time", async () => {
    const rows: Array<TableRow> = [];

    for (let index: number = 0; index < 25; index++) {
      // Four to a microsecond.
      rows.push(
        row(`b${String(index).padStart(2, "0")}`, 3_000, Math.floor(index / 4)),
      );
    }

    rows.push(row("c01", 2_000));

    const table: Table = new Table(rows);
    const { pages, given } = await readAll(table, 4);

    expect(pages.flat()).toEqual(idsOf(table.newestFirst()));
    expect(given).toBe(26);
    expect(
      pages.map((page: Array<string>) => {
        return page.length;
      }),
    ).toEqual([4, 4, 4, 4, 4, 4, 2]);
    // Every read is of that millisecond, less the rows read of it already.
    expect(
      table.reads.map((read: NewestFirstPageRead) => {
        return read.limit;
      }),
    ).toEqual([4, 8, 12, 16, 20, 24, 28]);
  });

  test("a row read already and deleted before the next page leaves none of the others out", async () => {
    const table: Table = mixedTable();
    const pages: Array<Array<string>> = [];

    await NewestFirstPages.forEach<ReadRow>({
      pageSize: 3,
      readPage: (read: NewestFirstPageRead) => {
        return table.read(read);
      },
      onPage: async (rows: Array<ReadRow>): Promise<void> => {
        pages.push(
          rows.map((readRow: ReadRow): string => {
            return readRow._id;
          }),
        );

        // a08 is deleted as soon as it is read, in the middle of its millisecond.
        if (
          rows.some((readRow: ReadRow): boolean => {
            return readRow._id === "a08";
          })
        ) {
          table.rows = table.rows.filter((tableRow: TableRow): boolean => {
            return tableRow.id !== "a08";
          });
        }
      },
    });

    expect(pages.flat()).toEqual(idsOf(mixedTable().newestFirst()));
  });

  test("stops when the caller has what it needs", async () => {
    const table: Table = mixedTable();
    const pages: Array<Array<string>> = [];

    const given: number = await NewestFirstPages.forEach<ReadRow>({
      pageSize: 4,
      readPage: (read: NewestFirstPageRead) => {
        return table.read(read);
      },
      onPage: async (rows: Array<ReadRow>): Promise<boolean> => {
        pages.push(
          rows.map((readRow: ReadRow): string => {
            return readRow._id;
          }),
        );
        return pages.length < 2;
      },
    });

    expect(pages).toEqual([
      ["a01", "a02", "a03", "a04"],
      ["a05", "a06", "a07", "a08"],
    ]);
    expect(given).toBe(8);
    expect(table.reads).toHaveLength(2);
  });

  test("an empty window is one read, and no page", async () => {
    const table: Table = new Table([]);
    const { pages, given } = await readAll(table, 10);

    expect(pages).toEqual([]);
    expect(given).toBe(0);
    expect(table.reads).toEqual([{ before: null, limit: 10 }]);
  });

  test("a window of exactly a page reads once more, to find nothing", async () => {
    const table: Table = new Table([row("d1", 3_000), row("d2", 2_000)]);
    const { pages } = await readAll(table, 2);

    expect(pages).toEqual([["d1", "d2"]]);
    expect(table.reads).toEqual([
      { before: null, limit: 2 },
      { before: new Date(2_001), limit: 3 },
    ]);
  });

  test("a page size below one reads a row at a time", async () => {
    const table: Table = mixedTable();
    const { pages } = await readAll(table, 0.5);

    expect(table.reads[0]!.limit).toBe(1);
    expect(pages.flat()).toEqual(idsOf(table.newestFirst()));
  });

  test("a page whose rows were read without createdAt cannot be followed", async () => {
    await expect(
      NewestFirstPages.forEach<ReadRow>({
        pageSize: 2,
        readPage: async (): Promise<Array<ReadRow>> => {
          return [
            { _id: "e1", createdAt: new Date(2_000) },
            { _id: "e2", createdAt: undefined },
          ];
        },
        onPage: async (): Promise<void> => {},
      }),
    ).rejects.toThrow("select createdAt to read the next page");
  });
});
