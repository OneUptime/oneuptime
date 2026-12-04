import { afterEach, describe, expect, jest, test } from "@jest/globals";
import InventoryItemService from "Common/Server/Services/InventoryItemService";
import InventoryItemRelationshipService from "Common/Server/Services/InventoryItemRelationshipService";
import logger from "Common/Server/Utils/Logger";
import { CoarseLastSeenAtBackfillPage } from "Common/Server/Utils/Telemetry/InventoryLastSeen";
import BackfillInventoryCoarseLastSeenAt, {
  PAGE_ATTEMPTS,
  PAGE_SIZE,
} from "../../../FeatureSet/Workers/DataMigrations/BackfillInventoryCoarseLastSeenAt";
import fs from "fs";
import type { SpyInstance } from "jest-mock";
import path from "path";

/*
 * BackfillInventoryCoarseLastSeenAt (#12217): InventoryItem's and
 * InventoryItemRelationship's coarseLastSeenAt, which the prune of what
 * telemetry stopped reporting now finds its candidates by, copied from
 * lastSeenAt for the discovered rows that were seen. The registry's bump
 * gives it to every row telemetry still reports; this is for the ones it no
 * longer does - the prune's. The page itself
 * (backfillCoarseLastSeenAtPage, buildCoarseLastSeenAtBackfillStatement) is
 * pinned in Common's InventoryLastSeen and, against Postgres,
 * InventoryLastSeenWritesPostgres. Pinned here: its place among the data
 * migrations, that it backfills the items and then the relationships, each
 * by id until a short page, that a failing page is tried again and one that
 * keeps failing stops the run unrecorded, and that rollback changes nothing.
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const MIGRATION_NAME: string = "BackfillInventoryCoarseLastSeenAt";

const DATA_MIGRATIONS_DIR: string = path.join(
  __dirname,
  "../../../FeatureSet/Workers/DataMigrations",
);

// Ids that sort as text, as Postgres orders a uuid.
function idOf(index: number): string {
  return `00000000-0000-4000-8000-${index.toString().padStart(12, "0")}`;
}

interface PageAsked {
  table: string;
  afterId?: string | undefined;
  limit: number;
}

type PageReader = (data: {
  afterId?: string | undefined;
  limit: number;
}) => Promise<CoarseLastSeenAtBackfillPage>;

/*
 * A table of `rows` rows still to write, as the page statement reads it:
 * the next `limit` after the cursor, by id.
 */
function pagesOf(
  table: string,
  rows: number,
  asked: Array<PageAsked>,
): PageReader {
  return async (data: {
    afterId?: string | undefined;
    limit: number;
  }): Promise<CoarseLastSeenAtBackfillPage> => {
    asked.push({ table, afterId: data.afterId, limit: data.limit });
    const start: number = data.afterId
      ? Number(data.afterId.split("-").pop()) + 1
      : 0;
    const read: number = Math.max(0, Math.min(data.limit, rows - start));

    return {
      read: read,
      written: read,
      lastId: read > 0 ? idOf(start + read - 1) : undefined,
    };
  };
}

function stubPages(items: number, relationships: number): Array<PageAsked> {
  const asked: Array<PageAsked> = [];

  jest
    .spyOn(InventoryItemService, "backfillCoarseLastSeenAtPage")
    .mockImplementation(pagesOf("items", items, asked));
  jest
    .spyOn(InventoryItemRelationshipService, "backfillCoarseLastSeenAtPage")
    .mockImplementation(pagesOf("relationships", relationships, asked));

  return asked;
}

function registeredNames(): Array<string> {
  const source: string = fs.readFileSync(
    path.join(DATA_MIGRATIONS_DIR, "Index.ts"),
    "utf8",
  );

  return [...source.matchAll(/^\s+new (\w+)\(\),?$/gm)].map(
    (match: RegExpMatchArray) => {
      return match[1]!;
    },
  );
}

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("BackfillInventoryCoarseLastSeenAt", () => {
  describe("registration", () => {
    test("is imported and instantiated in DataMigrations/Index.ts", () => {
      const source: string = fs.readFileSync(
        path.join(DATA_MIGRATIONS_DIR, "Index.ts"),
        "utf8",
      );

      expect(source).toContain(
        `import ${MIGRATION_NAME} from "./${MIGRATION_NAME}";`,
      );
      expect(source).toContain(`new ${MIGRATION_NAME}(),`);
    });

    test("is registered once, before the two slots kept last", () => {
      const registered: Array<string> = registeredNames();

      expect(
        registered.filter((name: string): boolean => {
          return name === MIGRATION_NAME;
        }),
      ).toHaveLength(1);
      expect(registered.indexOf(MIGRATION_NAME)).toBeLessThan(
        registered.indexOf("BackfillIncidentCallTranscriptSignInAccount"),
      );
      expect(registered.slice(-2)).toEqual([
        "BackfillIncidentCallTranscriptSignInAccount",
        "AddAuditLogMcpClientColumns",
      ]);
    });

    test("carries its own name, the key the migration runner records as executed", () => {
      expect(new BackfillInventoryCoarseLastSeenAt().name).toBe(MIGRATION_NAME);
    });

    test("runs on a clustered ClickHouse too: it is Postgres only", () => {
      expect(new BackfillInventoryCoarseLastSeenAt().runsInClusterMode()).toBe(
        true,
      );
    });

    test("rollback changes nothing: the columns go with the schema migration", async () => {
      const asked: Array<PageAsked> = stubPages(5, 5);

      await new BackfillInventoryCoarseLastSeenAt().rollback();

      expect(asked).toHaveLength(0);
    });
  });

  describe("how it walks the tables", () => {
    test("the items, then the relationships, each by id - every page after the last id of the one before - until a short page", async () => {
      const asked: Array<PageAsked> = stubPages(2 * PAGE_SIZE + 17, 40);

      await new BackfillInventoryCoarseLastSeenAt().migrate();

      expect(asked).toEqual([
        { table: "items", afterId: undefined, limit: PAGE_SIZE },
        { table: "items", afterId: idOf(PAGE_SIZE - 1), limit: PAGE_SIZE },
        { table: "items", afterId: idOf(2 * PAGE_SIZE - 1), limit: PAGE_SIZE },
        { table: "relationships", afterId: undefined, limit: PAGE_SIZE },
      ]);
      expect(logger.info).toHaveBeenCalledWith(
        `${MIGRATION_NAME}: coarseLastSeenAt written for ${2 * PAGE_SIZE + 17} discovered items, in 3 pages.`,
      );
      expect(logger.info).toHaveBeenCalledWith(
        `${MIGRATION_NAME}: coarseLastSeenAt written for 40 discovered relationships, in 1 pages.`,
      );
    });

    test("a full last page reads one more, empty page, and stops", async () => {
      const asked: Array<PageAsked> = stubPages(PAGE_SIZE, 0);

      await new BackfillInventoryCoarseLastSeenAt().migrate();

      expect(asked).toEqual([
        { table: "items", afterId: undefined, limit: PAGE_SIZE },
        { table: "items", afterId: idOf(PAGE_SIZE - 1), limit: PAGE_SIZE },
        { table: "relationships", afterId: undefined, limit: PAGE_SIZE },
      ]);
    });

    test("counts what each page wrote, not what it read: a bump may have written a row first", async () => {
      stubPages(0, 0);
      jest
        .spyOn(InventoryItemService, "backfillCoarseLastSeenAtPage")
        .mockResolvedValueOnce({
          read: PAGE_SIZE,
          written: PAGE_SIZE - 3,
          lastId: idOf(PAGE_SIZE - 1),
        })
        .mockResolvedValueOnce({ read: 4, written: 4, lastId: idOf(1003) });

      await new BackfillInventoryCoarseLastSeenAt().migrate();

      expect(logger.info).toHaveBeenCalledWith(
        `${MIGRATION_NAME}: coarseLastSeenAt written for ${PAGE_SIZE + 1} discovered items, in 2 pages.`,
      );
    });
  });

  describe("a page that fails", () => {
    test("is tried again, from the same cursor, and the walk goes on", async () => {
      stubPages(0, 0);
      const failure: Error = new Error(
        "canceling statement due to lock timeout",
      );
      const page: SpyInstance<
        typeof InventoryItemRelationshipService.backfillCoarseLastSeenAtPage
      > = jest
        .spyOn(InventoryItemRelationshipService, "backfillCoarseLastSeenAtPage")
        .mockRejectedValueOnce(failure)
        .mockResolvedValueOnce({ read: 2, written: 2, lastId: idOf(1) });

      await new BackfillInventoryCoarseLastSeenAt().migrate();

      expect(page).toHaveBeenCalledTimes(2);
      expect(page.mock.calls[1]![0]).toEqual({
        afterId: undefined,
        limit: PAGE_SIZE,
      });
      expect(logger.warn).toHaveBeenCalledWith(failure);
    });

    test(`stops the run after ${PAGE_ATTEMPTS} tries, so it is not recorded as done and the next boot carries on`, async () => {
      stubPages(0, 0);
      const failure: Error = new Error("connection terminated");
      const page: SpyInstance<
        typeof InventoryItemService.backfillCoarseLastSeenAtPage
      > = jest
        .spyOn(InventoryItemService, "backfillCoarseLastSeenAtPage")
        .mockRejectedValue(failure);

      await expect(
        new BackfillInventoryCoarseLastSeenAt().migrate(),
      ).rejects.toBe(failure);
      expect(page).toHaveBeenCalledTimes(PAGE_ATTEMPTS);
      expect(
        InventoryItemRelationshipService.backfillCoarseLastSeenAtPage,
      ).not.toHaveBeenCalled();
    });
  });
});
