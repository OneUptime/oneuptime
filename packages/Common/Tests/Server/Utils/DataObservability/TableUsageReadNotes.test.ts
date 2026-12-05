import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import DataAsset from "../../../../Models/DatabaseModels/DataAsset";
import DataAssetService from "../../../../Server/Services/DataAssetService";
import TableUsageDiscovery, {
  getNoteReadsParameters,
  NOTE_READS_PAGE_SIZE,
  NOTE_READS_SQL,
  UsageDraft,
} from "../../../../Server/Utils/DataObservability/TableUsageDiscovery";
import { DataAssetAccessKind } from "../../../../Types/DataObservability/DataAssetUsage";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * THE TABLES A TABLE USAGE RUN SAW READ ARE NOTED A PAGE A STATEMENT
 * (#12578).
 *
 * A table a service was seen reading in its database spans was read then,
 * so a run moves the table's last read (lastReadAt, unreadSince) as
 * noteObservedRead works it out, at most once an hour. It used to write
 * each changed table with an UPDATE of its own: a project whose services
 * read 2,000 tables wrote 2,000 statements once an hour. Now it reads the
 * tables 500 at a time, as before, and writes the changed ones of each
 * page in one statement (NOTE_READS_SQL). Postgres runs that statement in
 * TableUsageWritesPostgres.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12578000-0000-4000-8000-0000000000a1",
);
const STORE_ID: string = "12578000-0000-4000-8000-0000000000b1";
const SERVICE_ID: string = "12578000-0000-4000-8000-0000000000c1";
const OTHER_SERVICE_ID: string = "12578000-0000-4000-8000-0000000000c2";

const tableId: (n: number) => string = (n: number): string => {
  return `12578000-0000-4000-8000-${String(n).padStart(12, "0")}`;
};

const at: (time: string) => Date = (time: string): Date => {
  return new Date(`2026-11-03T${time}:00.000Z`);
};

function draft(data: {
  table: number;
  lastSeenAt: Date;
  serviceId?: string | undefined;
  accessKind?: DataAssetAccessKind | undefined;
}): UsageDraft {
  return {
    dataAssetId: tableId(data.table),
    dataStoreId: STORE_ID,
    serviceId: data.serviceId || SERVICE_ID,
    accessKind: data.accessKind || DataAssetAccessKind.Read,
    operations: ["SELECT"],
    callCount: 1,
    errorCount: 0,
    lastSeenAt: data.lastSeenAt,
  };
}

// noteReads, as the run calls it once its usages are written.
interface ReadNotes {
  noteReads: (projectId: ObjectID, drafts: Array<UsageDraft>) => Promise<void>;
}

const discovery: ReadNotes = TableUsageDiscovery as unknown as ReadNotes;

describe("TableUsageDiscovery.noteReads (#12578)", () => {
  // Each table's last read as kept, by its id: none when not listed.
  let kept: Map<string, { lastReadAt?: Date; unreadSince?: Date }>;
  let pagesRead: Array<Array<string>>;
  let query: Mock<
    (sql: string, parameters: Array<unknown>) => Promise<unknown>
  >;

  beforeEach(() => {
    kept = new Map();
    pagesRead = [];
    query = jest.fn(
      (_sql: string, _parameters: Array<unknown>): Promise<unknown> => {
        return Promise.resolve([]);
      },
    );

    jest.spyOn(DataAssetService, "findBy").mockImplementation((async (data: {
      query: JSONObject;
      limit: number;
    }) => {
      // QueryHelper.any's ids, as the Raw operator holds them.
      const ids: Array<string> = (
        Object.values(
          (
            data.query["_id"] as unknown as {
              objectLiteralParameters: Record<string, Array<string>>;
            }
          ).objectLiteralParameters,
        )[0] || []
      ).map((id: unknown): string => {
        return String(id);
      });

      expect(data.query["projectId"]).toBe(PROJECT_ID);
      expect(ids.length).toBeLessThanOrEqual(data.limit);
      pagesRead.push(ids);

      return ids.map((id: string): DataAsset => {
        const asset: DataAsset = new DataAsset(new ObjectID(id));
        const state: { lastReadAt?: Date; unreadSince?: Date } | undefined =
          kept.get(id);

        if (state?.lastReadAt) {
          asset.lastReadAt = state.lastReadAt;
        }

        if (state?.unreadSince) {
          asset.unreadSince = state.unreadSince;
        }

        return asset;
      });
    }) as never);

    jest
      .spyOn(DataAssetService, "getRepository")
      .mockReturnValue({ manager: { query } } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("writes the tables whose last read moved in one statement, each as noteObservedRead works it out", async () => {
    // Read before, more than an hour ago: moves up to its latest read here.
    kept.set(tableId(2), {
      lastReadAt: at("08:00"),
      unreadSince: at("08:00"),
    });
    // Read within the hour of this run's read: kept as it is.
    kept.set(tableId(3), {
      lastReadAt: at("11:20"),
      unreadSince: at("11:20"),
    });

    await discovery.noteReads(PROJECT_ID, [
      // Never read before; read by two services, the later read noted.
      draft({ table: 1, lastSeenAt: at("11:40") }),
      draft({ table: 1, lastSeenAt: at("11:50"), serviceId: OTHER_SERVICE_ID }),
      draft({ table: 2, lastSeenAt: at("11:45") }),
      draft({ table: 3, lastSeenAt: at("11:45") }),
      // Only written: no read to note.
      draft({
        table: 4,
        lastSeenAt: at("11:45"),
        accessKind: DataAssetAccessKind.Write,
      }),
    ]);

    expect(pagesRead).toEqual([[tableId(1), tableId(2), tableId(3)]]);
    expect(query).toHaveBeenCalledTimes(1);
    expect(query.mock.calls[0]![0]).toBe(NOTE_READS_SQL);
    expect(query.mock.calls[0]![1]).toEqual([
      PROJECT_ID.toString(),
      [tableId(1), tableId(2)],
      [at("11:50").toISOString(), at("11:45").toISOString()],
      [at("11:50").toISOString(), at("11:45").toISOString()],
    ]);
  });

  test("sends no statement when no table's last read moved", async () => {
    kept.set(tableId(1), {
      lastReadAt: at("11:30"),
      unreadSince: at("11:30"),
    });

    await discovery.noteReads(PROJECT_ID, [
      draft({ table: 1, lastSeenAt: at("11:45") }),
    ]);
    await discovery.noteReads(PROJECT_ID, []);

    expect(pagesRead).toEqual([[tableId(1)]]);
    expect(query).not.toHaveBeenCalled();
  });

  test("notes 1,200 tables in three statements, one a page of at most 500", async () => {
    const drafts: Array<UsageDraft> = [];

    for (let table: number = 0; table < 1_200; table++) {
      drafts.push(draft({ table, lastSeenAt: at("11:40") }));
    }

    await discovery.noteReads(PROJECT_ID, drafts);

    expect(NOTE_READS_PAGE_SIZE).toBe(500);
    expect(
      pagesRead.map((page: Array<string>): number => {
        return page.length;
      }),
    ).toEqual([500, 500, 200]);
    expect(query).toHaveBeenCalledTimes(3);
    expect(
      query.mock.calls.map((call: Array<unknown>): number => {
        return ((call[1] as Array<unknown>)[1] as Array<string>).length;
      }),
    ).toEqual([500, 500, 200]);
    expect(
      query.mock.calls.flatMap((call: Array<unknown>): Array<string> => {
        return (call[1] as Array<unknown>)[1] as Array<string>;
      }),
    ).toEqual(
      drafts.map((each: UsageDraft): string => {
        return each.dataAssetId;
      }),
    );
  });

  test("a statement that fails fails the run's read notes, as a table's write did", async () => {
    query.mockImplementation((): Promise<unknown> => {
      return Promise.reject(new Error("deadlock detected"));
    });

    await expect(
      discovery.noteReads(PROJECT_ID, [
        draft({ table: 1, lastSeenAt: at("11:40") }),
      ]),
    ).rejects.toThrow("deadlock detected");
  });
});

describe("getNoteReadsParameters (#12578)", () => {
  test("hands the statement the project, then the tables, their last reads and the times they are unread since, in the same order", () => {
    expect(
      getNoteReadsParameters(PROJECT_ID, [
        {
          dataAssetId: tableId(1),
          lastReadAt: at("11:40"),
          unreadSince: at("11:40"),
        },
        { dataAssetId: tableId(2), lastReadAt: null, unreadSince: null },
      ]),
    ).toEqual([
      PROJECT_ID.toString(),
      [tableId(1), tableId(2)],
      [at("11:40").toISOString(), null],
      [at("11:40").toISOString(), null],
    ]);
  });

  test("sets the last read, the time unread since and updatedAt of the project's live tables named, and nothing else", () => {
    const sql: string = NOTE_READS_SQL.replace(/\s+/g, " ");

    expect(sql).toBe(
      'UPDATE "DataAsset" AS "asset" SET "lastReadAt" = "noted"."lastReadAt", "unreadSince" = "noted"."unreadSince", "updatedAt" = CURRENT_TIMESTAMP FROM unnest($2::uuid[], $3::timestamptz[], $4::timestamptz[]) AS "noted"("dataAssetId", "lastReadAt", "unreadSince") WHERE "asset"."_id" = "noted"."dataAssetId" AND "asset"."projectId" = $1 AND "asset"."deletedAt" IS NULL',
    );
  });
});
