import UserOnCallShiftReminderService from "../../../Server/Services/UserOnCallShiftReminderService";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * findAllBy READS PAST THE LAST ID OF EACH PAGE WHEN IT READS IN THE
 * ORDER OF THE PRIMARY KEY (#12192).
 *
 * findAllBy reads every row a query matches, LIMIT_MAX at a time. By
 * OFFSET, each page reads again, and drops, every row before it: N rows
 * past LIMIT_MAX cost N^2 / (2 * LIMIT_MAX) row visits. A read in the
 * order of the primary key alone reads each page after the first past the
 * last id of the one before - an index range scan - and every other order
 * goes on by OFFSET, as before.
 *
 * A fake table answers the reads as Postgres would: past an id, in the
 * order asked, OFFSET and LIMIT applied.
 */

type Row = { _id: string };

interface Read {
  query: Record<string, unknown>;
  sort: Record<string, unknown> | undefined;
  skip: number;
  limit: number;
}

// The n-th id: the ids sort as their numbers do.
function idOf(n: number): string {
  return `12192000-0000-4000-8000-${n.toString().padStart(12, "0")}`;
}

function rowsOf(count: number): Array<Row> {
  return Array.from({ length: count }, (_: unknown, index: number): Row => {
    return { _id: idOf(index + 1) };
  });
}

function idsOf(rows: Array<Row>): Array<string> {
  return rows.map((row: Row): string => {
    return row._id;
  });
}

type PastId = { direction: ">" | "<"; id: string };

/*
 * The condition a read keeps to past an id: its direction and the id, or
 * null when it is no such condition.
 */
function pastIdOf(condition: unknown): PastId | null {
  if (!(condition instanceof FindOperator) || condition.type !== "raw") {
    return null;
  }

  const entries: Array<[string, unknown]> = Object.entries(
    condition.objectLiteralParameters || {},
  );

  if (entries.length !== 1 || typeof entries[0]![1] !== "string") {
    return null;
  }

  const [name, id] = entries[0]! as [string, string];
  const sql: string = condition.getSql!("column");

  if (sql === `(column > :${name})`) {
    return { direction: ">", id };
  }

  if (sql === `(column < :${name})`) {
    return { direction: "<", id };
  }

  return null;
}

// The conditions on one column: each part of an And, or the one.
function partsOf(condition: unknown): Array<unknown> {
  if (condition instanceof FindOperator && condition.type === "and") {
    return condition.value as unknown as Array<unknown>;
  }

  return condition === undefined ? [] : [condition];
}

// The cursor a read's condition on `_id` holds, alone or beside another.
function cursorOf(condition: unknown): PastId | null {
  for (const part of partsOf(condition)) {
    const pastId: PastId | null = pastIdOf(part);

    if (pastId) {
      return pastId;
    }
  }

  return null;
}

describe("findAllBy reads past the last id of each page in the order of the primary key (#12192)", () => {
  let reads: Array<Read> = [];
  let table: Array<Row> = [];

  beforeEach(() => {
    reads = [];
    table = [];

    getJestSpyOn(UserOnCallShiftReminderService, "findBy").mockImplementation(
      async (args: {
        query: Record<string, unknown>;
        sort?: Record<string, unknown>;
        skip?: number;
        limit?: number;
      }): Promise<Array<Row>> => {
        const read: Read = {
          query: args.query,
          sort: args.sort,
          skip: Number(args.skip || 0),
          limit: Number(args.limit || LIMIT_MAX),
        };

        reads.push(read);

        const descending: boolean = args.sort?.["_id"] === SortOrder.Descending;
        const pastId: PastId | null = cursorOf(args.query["_id"]);

        return table
          .filter((row: Row): boolean => {
            if (!pastId) {
              return true;
            }

            return pastId.direction === ">"
              ? row._id > pastId.id
              : row._id < pastId.id;
          })
          .sort((left: Row, right: Row): number => {
            const order: number = left._id < right._id ? -1 : 1;
            return descending ? -order : order;
          })
          .slice(read.skip, read.skip + read.limit);
      },
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("in the key's ascending order: every page after the first is read past the last id, with no OFFSET", async () => {
    table = rowsOf(LIMIT_MAX * 2 + 5);

    const rows: Array<Row> = (await UserOnCallShiftReminderService.findAllBy({
      query: {},
      sort: { _id: SortOrder.Ascending },
      props: { isRoot: true },
    })) as unknown as Array<Row>;

    expect(idsOf(rows)).toEqual(idsOf(table));

    expect(
      reads.map((read: Read) => {
        return {
          skip: read.skip,
          limit: read.limit,
          past: pastIdOf(read.query["_id"]),
        };
      }),
    ).toEqual([
      { skip: 0, limit: LIMIT_MAX, past: null },
      {
        skip: 0,
        limit: LIMIT_MAX,
        past: { direction: ">", id: idOf(LIMIT_MAX) },
      },
      {
        skip: 0,
        limit: LIMIT_MAX,
        past: { direction: ">", id: idOf(LIMIT_MAX * 2) },
      },
    ]);

    for (const read of reads) {
      expect(read.sort).toEqual({ _id: SortOrder.Ascending });
    }
  });

  test("in the key's descending order: every page after the first is read below the last id", async () => {
    table = rowsOf(LIMIT_MAX + 3);

    const rows: Array<Row> = (await UserOnCallShiftReminderService.findAllBy({
      query: {},
      sort: { _id: SortOrder.Descending },
      props: { isRoot: true },
    })) as unknown as Array<Row>;

    expect(idsOf(rows)).toEqual(idsOf([...table].reverse()));

    expect(
      reads.map((read: Read) => {
        return { skip: read.skip, past: pastIdOf(read.query["_id"]) };
      }),
    ).toEqual([
      { skip: 0, past: null },
      { skip: 0, past: { direction: "<", id: idOf(4) } },
    ]);
  });

  test("a read that fills its last page whole reads once more past its last id, and finds nothing", async () => {
    table = rowsOf(LIMIT_MAX);

    const rows: Array<Row> = (await UserOnCallShiftReminderService.findAllBy({
      query: {},
      sort: { _id: SortOrder.Ascending },
      props: { isRoot: true },
    })) as unknown as Array<Row>;

    expect(rows).toHaveLength(LIMIT_MAX);
    expect(
      reads.map((read: Read) => {
        return pastIdOf(read.query["_id"]);
      }),
    ).toEqual([null, { direction: ">", id: idOf(LIMIT_MAX) }]);
  });

  test("the caller's skip is the first page's: the pages after it are read past the last id", async () => {
    table = rowsOf(LIMIT_MAX + 20);

    const rows: Array<Row> = (await UserOnCallShiftReminderService.findAllBy({
      query: {},
      sort: { _id: SortOrder.Ascending },
      skip: 7,
      props: { isRoot: true },
    })) as unknown as Array<Row>;

    expect(idsOf(rows)).toEqual(idsOf(table.slice(7)));
    expect(
      reads.map((read: Read) => {
        return { skip: read.skip, past: pastIdOf(read.query["_id"]) };
      }),
    ).toEqual([
      { skip: 7, past: null },
      { skip: 0, past: { direction: ">", id: idOf(LIMIT_MAX + 7) } },
    ]);
  });

  test("a limit is kept across the pages", async () => {
    table = rowsOf(LIMIT_MAX * 3);

    const rows: Array<Row> = (await UserOnCallShiftReminderService.findAllBy({
      query: {},
      sort: { _id: SortOrder.Ascending },
      limit: LIMIT_MAX + 1500,
      props: { isRoot: true },
    })) as unknown as Array<Row>;

    expect(idsOf(rows)).toEqual(idsOf(table.slice(0, LIMIT_MAX + 1500)));
    expect(
      reads.map((read: Read) => {
        return { limit: read.limit, past: pastIdOf(read.query["_id"]) };
      }),
    ).toEqual([
      { limit: LIMIT_MAX, past: null },
      { limit: 1500, past: { direction: ">", id: idOf(LIMIT_MAX) } },
    ]);
  });

  test("the query's own conditions are kept on every page, and one of its own on the key beside the cursor", async () => {
    table = rowsOf(LIMIT_MAX + 2);
    const projectId: ObjectID = ObjectID.generate();
    const ownIdCondition: unknown = QueryHelper.notNull();

    await UserOnCallShiftReminderService.findAllBy({
      query: { projectId: projectId, _id: ownIdCondition } as never,
      sort: { _id: SortOrder.Ascending },
      props: { isRoot: true },
    });

    expect(reads).toHaveLength(2);
    expect(reads[0]!.query["projectId"]).toBe(projectId);
    expect(reads[0]!.query["_id"]).toBe(ownIdCondition);

    expect(reads[1]!.query["projectId"]).toBe(projectId);

    const both: FindOperator<unknown> = reads[1]!.query[
      "_id"
    ] as FindOperator<unknown>;

    expect(both).toBeInstanceOf(FindOperator);
    expect(both.type).toBe("and");

    const parts: Array<unknown> = both.value as unknown as Array<unknown>;

    expect(parts).toHaveLength(2);
    expect(parts[0]).toBe(ownIdCondition);
    expect(pastIdOf(parts[1])).toEqual({ direction: ">", id: idOf(LIMIT_MAX) });
  });

  test("a plain id the query names is kept as equal to it beside the cursor", async () => {
    const onlyId: string = idOf(1);
    table = rowsOf(1);

    getJestSpyOn(UserOnCallShiftReminderService, "findBy")
      .mockResolvedValueOnce(
        Array.from({ length: LIMIT_MAX }, (_: unknown, index: number): Row => {
          return { _id: idOf(index + 1) };
        }),
      )
      .mockResolvedValueOnce([]);

    await UserOnCallShiftReminderService.findAllBy({
      query: { _id: onlyId } as never,
      sort: { _id: SortOrder.Ascending },
      props: { isRoot: true },
    });

    const findBy: jest.Mock =
      UserOnCallShiftReminderService.findBy as unknown as jest.Mock;
    const second: Record<string, unknown> = (
      findBy.mock.calls[1]![0] as { query: Record<string, unknown> }
    ).query;
    const both: FindOperator<unknown> = second["_id"] as FindOperator<unknown>;
    const parts: Array<FindOperator<unknown>> = both.value as unknown as Array<
      FindOperator<unknown>
    >;

    expect(both.type).toBe("and");
    expect(parts[0]!.type).toBe("equal");
    expect(parts[0]!.value).toBe(onlyId);
    expect(pastIdOf(parts[1])).toEqual({ direction: ">", id: idOf(LIMIT_MAX) });
  });

  /*
   * A list of ids (Includes) is no FindOperator until the read serializes
   * it: AND-ed as it is, the id would be compared with the object.
   */
  test("a list of ids the query names is kept as the read runs it, beside the cursor", async () => {
    table = rowsOf(LIMIT_MAX + 5);
    const named: Includes = new Includes(
      table.map((row: Row): ObjectID => {
        return new ObjectID(row._id);
      }),
    );

    const rows: Array<Row> = (await UserOnCallShiftReminderService.findAllBy({
      query: { _id: named } as never,
      sort: { _id: SortOrder.Ascending },
      props: { isRoot: true },
    })) as unknown as Array<Row>;

    expect(rows).toHaveLength(LIMIT_MAX + 5);
    expect(reads).toHaveLength(2);
    expect(reads[0]!.query["_id"]).toBe(named);

    const both: FindOperator<unknown> = reads[1]!.query[
      "_id"
    ] as FindOperator<unknown>;
    const parts: Array<FindOperator<unknown>> = both.value as unknown as Array<
      FindOperator<unknown>
    >;

    expect(both.type).toBe("and");
    expect(parts[0]).toBeInstanceOf(FindOperator);
    expect(parts[0]!.type).not.toBe("equal");

    const listed: string = JSON.stringify({
      value: parts[0]!.value,
      parameters: parts[0]!.objectLiteralParameters,
    });

    expect(listed).toContain(idOf(1));
    expect(listed).toContain(idOf(LIMIT_MAX + 5));
    expect(pastIdOf(parts[1])).toEqual({ direction: ">", id: idOf(LIMIT_MAX) });
  });

  test("an ObjectID the query names is kept as the read runs it, beside the cursor", async () => {
    const onlyId: ObjectID = new ObjectID(idOf(1));

    getJestSpyOn(UserOnCallShiftReminderService, "findBy")
      .mockResolvedValueOnce(rowsOf(LIMIT_MAX))
      .mockResolvedValueOnce([]);

    await UserOnCallShiftReminderService.findAllBy({
      query: { _id: onlyId } as never,
      sort: { _id: SortOrder.Ascending },
      props: { isRoot: true },
    });

    const findBy: jest.Mock =
      UserOnCallShiftReminderService.findBy as unknown as jest.Mock;
    const second: Record<string, unknown> = (
      findBy.mock.calls[1]![0] as { query: Record<string, unknown> }
    ).query;
    const parts: Array<FindOperator<unknown>> = (
      second["_id"] as FindOperator<unknown>
    ).value as unknown as Array<FindOperator<unknown>>;

    // Compared with the id's text, never with the object.
    expect(parts[0]).toBeInstanceOf(FindOperator);
    expect(
      JSON.stringify({
        value: parts[0]!.value,
        parameters: parts[0]!.objectLiteralParameters,
      }),
    ).toContain(`"${idOf(1)}"`);
    expect(pastIdOf(parts[1])).toEqual({ direction: ">", id: idOf(LIMIT_MAX) });
  });

  test("the caller's own sort object is not changed", async () => {
    table = rowsOf(LIMIT_MAX + 1);
    const sort: Record<string, SortOrder> = { _id: SortOrder.Ascending };
    const query: Record<string, unknown> = {};

    await UserOnCallShiftReminderService.findAllBy({
      query: query as never,
      sort: sort as never,
      props: { isRoot: true },
    });

    expect(sort).toEqual({ _id: SortOrder.Ascending });
    expect(query).toEqual({});
  });

  describe("every other order goes on by OFFSET, as before", () => {
    const orders: Array<[string, Record<string, SortOrder> | undefined]> = [
      ["no order (newest first)", undefined],
      ["an empty order", {}],
      ["another column's order", { createdAt: SortOrder.Descending }],
      [
        "the key after another column",
        { createdAt: SortOrder.Descending, _id: SortOrder.Ascending },
      ],
      [
        "the key before another column",
        { _id: SortOrder.Ascending, createdAt: SortOrder.Descending },
      ],
    ];

    test.each(orders)(
      "%s",
      async (_name: string, sort: Record<string, SortOrder> | undefined) => {
        table = rowsOf(LIMIT_MAX * 2 + 1);

        const rows: Array<Row> =
          (await UserOnCallShiftReminderService.findAllBy({
            query: {},
            ...(sort ? { sort: sort as never } : {}),
            props: { isRoot: true },
          })) as unknown as Array<Row>;

        expect(rows).toHaveLength(LIMIT_MAX * 2 + 1);
        expect(
          reads.map((read: Read) => {
            return { skip: read.skip, past: read.query["_id"] };
          }),
        ).toEqual([
          { skip: 0, past: undefined },
          { skip: LIMIT_MAX, past: undefined },
          { skip: LIMIT_MAX * 2, past: undefined },
        ]);
      },
    );

    test("an order by the key that the service reads its own way", async () => {
      table = rowsOf(LIMIT_MAX + 1);

      getJestSpyOn(
        UserOnCallShiftReminderService,
        "getReadSort",
      ).mockReturnValue({ createdAt: SortOrder.Descending });

      await UserOnCallShiftReminderService.findAllBy({
        query: {},
        sort: { _id: SortOrder.Ascending },
        props: { isRoot: true },
      });

      expect(
        reads.map((read: Read) => {
          return { skip: read.skip, past: read.query["_id"] };
        }),
      ).toEqual([
        { skip: 0, past: undefined },
        { skip: LIMIT_MAX, past: undefined },
      ]);
    });
  });

  describe("a page that comes back out of the key's order goes on by OFFSET", () => {
    test("a first page out of order: the next is read by OFFSET", async () => {
      const outOfOrder: Array<Row> = rowsOf(LIMIT_MAX).reverse();

      getJestSpyOn(UserOnCallShiftReminderService, "findBy")
        .mockResolvedValueOnce(outOfOrder)
        .mockResolvedValueOnce([{ _id: idOf(LIMIT_MAX + 1) }]);

      const rows: Array<Row> = (await UserOnCallShiftReminderService.findAllBy({
        query: {},
        sort: { _id: SortOrder.Ascending },
        props: { isRoot: true },
      })) as unknown as Array<Row>;

      expect(rows).toHaveLength(LIMIT_MAX + 1);

      const findBy: jest.Mock =
        UserOnCallShiftReminderService.findBy as unknown as jest.Mock;
      const second: { skip: number; query: Record<string, unknown> } = findBy
        .mock.calls[1]![0] as { skip: number; query: Record<string, unknown> };

      expect(second.skip).toBe(LIMIT_MAX);
      expect(second.query["_id"]).toBeUndefined();
    });

    test("a page read past the last id that comes back out of order is dropped, and read again by OFFSET", async () => {
      const first: Array<Row> = rowsOf(LIMIT_MAX);
      const pastLastIdOutOfOrder: Array<Row> = [
        { _id: idOf(LIMIT_MAX + 2) },
        { _id: idOf(LIMIT_MAX + 1) },
      ];
      const byOffset: Array<Row> = [
        { _id: idOf(LIMIT_MAX + 1) },
        { _id: idOf(LIMIT_MAX + 2) },
      ];

      getJestSpyOn(UserOnCallShiftReminderService, "findBy")
        .mockResolvedValueOnce(first)
        .mockResolvedValueOnce(pastLastIdOutOfOrder)
        .mockResolvedValueOnce(byOffset);

      const rows: Array<Row> = (await UserOnCallShiftReminderService.findAllBy({
        query: {},
        sort: { _id: SortOrder.Ascending },
        props: { isRoot: true },
      })) as unknown as Array<Row>;

      expect(idsOf(rows)).toEqual([...idsOf(first), ...idsOf(byOffset)]);

      const findBy: jest.Mock =
        UserOnCallShiftReminderService.findBy as unknown as jest.Mock;

      expect(findBy).toHaveBeenCalledTimes(3);

      const calls: Array<{ skip: number; query: Record<string, unknown> }> =
        findBy.mock.calls.map((call: Array<unknown>) => {
          return call[0] as { skip: number; query: Record<string, unknown> };
        });

      expect(pastIdOf(calls[1]!.query["_id"])).toEqual({
        direction: ">",
        id: idOf(LIMIT_MAX),
      });
      expect(calls[2]!.skip).toBe(LIMIT_MAX);
      expect(calls[2]!.query["_id"]).toBeUndefined();
    });

    test("a page past the last id whose first row is not past it is read again by OFFSET", async () => {
      const first: Array<Row> = rowsOf(LIMIT_MAX);

      // The first page again: a read that ignored the cursor.
      getJestSpyOn(UserOnCallShiftReminderService, "findBy")
        .mockResolvedValueOnce(first)
        .mockResolvedValueOnce(first)
        .mockResolvedValueOnce([{ _id: idOf(LIMIT_MAX + 1) }]);

      const rows: Array<Row> = (await UserOnCallShiftReminderService.findAllBy({
        query: {},
        sort: { _id: SortOrder.Ascending },
        props: { isRoot: true },
      })) as unknown as Array<Row>;

      expect(idsOf(rows)).toEqual(idsOf(rowsOf(LIMIT_MAX + 1)));
    });

    test("a row with no id: the next page is read by OFFSET", async () => {
      const first: Array<Row> = rowsOf(LIMIT_MAX);
      delete (first[5] as { _id?: string })._id;

      getJestSpyOn(UserOnCallShiftReminderService, "findBy")
        .mockResolvedValueOnce(first)
        .mockResolvedValueOnce([{ _id: idOf(LIMIT_MAX + 1) }]);

      await UserOnCallShiftReminderService.findAllBy({
        query: {},
        sort: { _id: SortOrder.Ascending },
        props: { isRoot: true },
      });

      const findBy: jest.Mock =
        UserOnCallShiftReminderService.findBy as unknown as jest.Mock;
      const second: { skip: number; query: Record<string, unknown> } = findBy
        .mock.calls[1]![0] as { skip: number; query: Record<string, unknown> };

      expect(second.skip).toBe(LIMIT_MAX);
      expect(second.query["_id"]).toBeUndefined();
    });

    test("ids in upper case are compared as Postgres orders them", async () => {
      /*
       * Postgres orders uuids by their bytes; "A" sorts before "b" as text
       * but is 0xa, after 0x0-0x9 and before 0xb. Ids with letters in
       * either case are compared as their lower case.
       */
      const lettered: (n: number) => string = (n: number): string => {
        return `abcdef00-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
      };
      const first: Array<Row> = Array.from(
        { length: LIMIT_MAX },
        (_: unknown, index: number): Row => {
          const id: string = lettered(index + 1);
          return { _id: index % 2 === 0 ? id.toUpperCase() : id };
        },
      );

      getJestSpyOn(UserOnCallShiftReminderService, "findBy")
        .mockResolvedValueOnce(first)
        .mockResolvedValueOnce([]);

      await UserOnCallShiftReminderService.findAllBy({
        query: {},
        sort: { _id: SortOrder.Ascending },
        props: { isRoot: true },
      });

      const findBy: jest.Mock =
        UserOnCallShiftReminderService.findBy as unknown as jest.Mock;
      const second: { skip: number; query: Record<string, unknown> } = findBy
        .mock.calls[1]![0] as { skip: number; query: Record<string, unknown> };

      expect(second.skip).toBe(0);
      expect(pastIdOf(second.query["_id"])).toEqual({
        direction: ">",
        id: lettered(LIMIT_MAX),
      });
    });
  });
});
