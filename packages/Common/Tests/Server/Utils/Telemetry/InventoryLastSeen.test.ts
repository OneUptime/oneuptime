import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import InventoryItemRelationshipService from "../../../../Server/Services/InventoryItemRelationshipService";
import InventoryItemService from "../../../../Server/Services/InventoryItemService";
import QueryUtil from "../../../../Server/Types/Database/QueryUtil";
import logger from "../../../../Server/Utils/Logger";
import { reconcileByNaturalKey } from "../../../../Server/Utils/Telemetry/EntityRegistry";
import {
  COARSE_LAST_SEEN_STEP_IN_MS,
  CoarseLastSeenAtBackfillStatement,
  buildCoarseLastSeenAtBackfillStatement,
  getCoarseLastSeenAtToWrite,
  getStaleEntitiesQuery,
  getStaleRelationshipsQuery,
  readCoarseLastSeenAtBackfillPage,
} from "../../../../Server/Utils/Telemetry/InventoryLastSeen";
import { ExtractedEntity } from "../../../../Server/Utils/Telemetry/TelemetryEntity";
import InventoryItem from "../../../../Models/DatabaseModels/InventoryItem";
import InventoryItemRelationship from "../../../../Models/DatabaseModels/InventoryItemRelationship";
import Query from "../../../../Server/Types/Database/Query";
import ObjectID from "../../../../Types/ObjectID";
import OneUptimeDate from "../../../../Types/Date";
import EntityRelationshipType from "../../../../Types/Telemetry/EntityRelationshipType";
import EntitySource from "../../../../Types/Telemetry/EntitySource";
import EntityType from "../../../../Types/Telemetry/EntityType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * "LAST SEEN" ON INVENTORY ROWS, AND THE COPY OF IT AN INDEX HOLDS (#12217).
 *
 * The entity registry's bump of lastSeenAt can be a HOT update only if it
 * changes no indexed column, so the prune's index holds coarseLastSeenAt,
 * lastSeenAt a day at a time. This pins what keeps that copy true - which
 * bump moves it, that a new row is made with it - and that the prune's
 * queries narrow by it and decide by lastSeenAt, and the backfill's
 * statement. InventoryLastSeenWritesPostgres runs them all on Postgres.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const ROW_ID: ObjectID = ObjectID.generate();
const DAY: number = 24 * 60 * 60 * 1000;
const SEEN: Date = new Date("2026-12-04T10:00:00.000Z");

function before(milliseconds: number): Date {
  return new Date(SEEN.getTime() - milliseconds);
}

function cutoffOf(operator: unknown): Date {
  const values: Array<unknown> = Object.values(
    (operator as FindOperator<unknown>).objectLiteralParameters || {},
  );
  expect(values).toHaveLength(1);
  return values[0] as Date;
}

function sqlOf(operator: unknown): string {
  return (operator as FindOperator<unknown>).getSql!("column");
}

beforeEach(() => {
  jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(true);
  jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
  jest.spyOn(logger, "error").mockImplementation(() => {});
  jest.spyOn(logger, "warn").mockImplementation(() => {});
  jest.spyOn(logger, "debug").mockImplementation(() => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("getCoarseLastSeenAtToWrite", () => {
  test("the step is a day", () => {
    expect(COARSE_LAST_SEEN_STEP_IN_MS).toBe(DAY);
  });

  test("a row with no coarse copy gets lastSeenAt", () => {
    for (const coarse of [null, undefined]) {
      expect(
        getCoarseLastSeenAtToWrite({
          coarseLastSeenAt: coarse,
          lastSeenAt: SEEN,
        }),
      ).toBe(SEEN);
    }
  });

  test("within the day it stays: nothing to write", () => {
    for (const behind of [0, 1, 5 * 60 * 1000, DAY - 1]) {
      expect(
        getCoarseLastSeenAtToWrite({
          coarseLastSeenAt: before(behind),
          lastSeenAt: SEEN,
        }),
      ).toBeUndefined();
    }
  });

  test("a day or more behind, it takes lastSeenAt", () => {
    for (const behind of [DAY, DAY + 1, 9 * DAY]) {
      expect(
        getCoarseLastSeenAtToWrite({
          coarseLastSeenAt: before(behind),
          lastSeenAt: SEEN,
        }),
      ).toBe(SEEN);
    }
  });

  test("ahead of lastSeenAt - a clock gone back - it takes lastSeenAt, so it is never later than it", () => {
    expect(
      getCoarseLastSeenAtToWrite({
        coarseLastSeenAt: new Date(SEEN.getTime() + 1),
        lastSeenAt: SEEN,
      }),
    ).toBe(SEEN);
  });

  test("a coarse copy read back as a string compares as its date", () => {
    expect(
      getCoarseLastSeenAtToWrite({
        coarseLastSeenAt: before(60 * 1000).toISOString() as unknown as Date,
        lastSeenAt: SEEN,
      }),
    ).toBeUndefined();
  });

  test("after every bump, coarse <= lastSeenAt < coarse + a day", () => {
    let coarse: Date | null = null;
    // Five-minute bumps over three days, with a gap of two and a clock that goes back once.
    const times: Array<number> = [];
    for (let minute: number = 0; minute <= 3 * 24 * 60; minute += 5) {
      if (minute < 30 * 60 || minute > 32 * 60) {
        times.push(SEEN.getTime() + minute * 60 * 1000);
      }
    }
    times.splice(100, 0, times[99]! - 10 * 60 * 1000);

    let steps: number = 0;
    for (const time of times) {
      const lastSeenAt: Date = new Date(time);
      const written: Date | undefined = getCoarseLastSeenAtToWrite({
        coarseLastSeenAt: coarse,
        lastSeenAt,
      });
      if (written) {
        coarse = written;
        steps++;
      }
      expect(coarse!.getTime()).toBeLessThanOrEqual(lastSeenAt.getTime());
      expect(lastSeenAt.getTime()).toBeLessThan(coarse!.getTime() + DAY);
    }
    // The first, one a day, and the clock going back: few writes of the copy.
    expect(steps).toBeLessThanOrEqual(6);
  });
});

describe("the bump (reconcileByNaturalKey)", () => {
  let written: Array<Record<string, unknown>> = [];

  function existing(coarseLastSeenAt: Date | undefined): InventoryItem {
    const item: InventoryItem = new InventoryItem();
    item.id = ROW_ID;
    item._id = ROW_ID.toString();
    if (coarseLastSeenAt) {
      item.coarseLastSeenAt = coarseLastSeenAt;
    }
    return item;
  }

  async function bump(row: InventoryItem): Promise<void> {
    jest
      .spyOn(InventoryItemService, "findOneBy")
      .mockResolvedValue(row as never);
    await reconcileByNaturalKey<InventoryItem>({
      service: InventoryItemService,
      query: { projectId: PROJECT_ID, entityKey: "k" },
      lastSeenAt: SEEN,
      describe: "entity k",
      rowFenceId: "p:k",
      buildModel: () => {
        return new InventoryItem();
      },
    });
  }

  beforeEach(() => {
    written = [];
    jest
      .spyOn(InventoryItemService, "updateColumnsByIdIfUnlockedWithoutHooks")
      .mockImplementation(
        async (input: { data: unknown }): Promise<boolean> => {
          written.push({ ...(input.data as Record<string, unknown>) });
          return true;
        },
      );
  });

  test("reads the row's coarse copy with it", async () => {
    await bump(existing(before(60 * 1000)));

    expect(InventoryItemService.findOneBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({ _id: true, coarseLastSeenAt: true }),
      }),
    );
  });

  test("within the day it writes lastSeenAt alone: no indexed column, a HOT update", async () => {
    await bump(existing(before(23 * 60 * 60 * 1000)));

    expect(written).toEqual([{ lastSeenAt: SEEN }]);
  });

  test("a day on, the coarse copy takes lastSeenAt in the same write", async () => {
    await bump(existing(before(DAY)));

    expect(written).toEqual([{ lastSeenAt: SEEN, coarseLastSeenAt: SEEN }]);
  });

  test("a row that has none gets one with its next bump", async () => {
    await bump(existing(undefined));

    expect(written).toEqual([{ lastSeenAt: SEEN, coarseLastSeenAt: SEEN }]);
  });

  test("so does the winner of a create race, bumped at once", async () => {
    jest
      .spyOn(InventoryItemService, "findOneBy")
      .mockResolvedValueOnce(null as never)
      .mockResolvedValueOnce(existing(undefined) as never);
    jest
      .spyOn(InventoryItemService, "create")
      .mockRejectedValue(new Error("duplicate key value") as never);

    await reconcileByNaturalKey<InventoryItem>({
      service: InventoryItemService,
      query: { projectId: PROJECT_ID, entityKey: "k" },
      lastSeenAt: SEEN,
      describe: "entity k",
      rowFenceId: "p:k",
      buildModel: () => {
        return new InventoryItem();
      },
    });

    expect(written).toEqual([{ lastSeenAt: SEEN, coarseLastSeenAt: SEEN }]);
  });
});

describe("a new row is made with its coarse copy, so the prune finds it from the start", () => {
  test("an item the registry makes", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(SEEN);
    jest
      .spyOn(InventoryItemService, "findOneBy")
      .mockResolvedValue(null as never);
    jest.spyOn(InventoryItemService, "countBy").mockResolvedValue({
      toNumber: () => {
        return 0;
      },
    } as never);
    const made: Array<InventoryItem> = [];
    jest
      .spyOn(InventoryItemService, "create")
      .mockImplementation(async (input: { data: InventoryItem }) => {
        made.push(input.data);
        return input.data;
      });

    const pod: ExtractedEntity = {
      entityType: EntityType.KubernetesPod,
      entityKey: "a1b2c3d4e5f60718",
      identifyingAttributes: { "k8s.pod.name": "checkout-0" },
    };
    await InventoryItemService.reconcileEntities({
      projectId: PROJECT_ID,
      entities: [pod],
    });

    expect(made).toHaveLength(1);
    expect(made[0]!.source).toBe(EntitySource.Discovered);
    expect(made[0]!.lastSeenAt).toEqual(SEEN);
    expect(made[0]!.coarseLastSeenAt).toEqual(SEEN);
  });

  test("a relationship the registry makes", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(SEEN);
    jest
      .spyOn(InventoryItemRelationshipService, "findOneBy")
      .mockResolvedValue(null as never);
    const made: Array<InventoryItemRelationship> = [];
    jest
      .spyOn(InventoryItemRelationshipService, "create")
      .mockImplementation(
        async (input: { data: InventoryItemRelationship }) => {
          made.push(input.data);
          return input.data;
        },
      );

    await InventoryItemRelationshipService.reconcileRelationships({
      projectId: PROJECT_ID,
      edges: [
        {
          fromEntityKey: "a1b2c3d4e5f60718",
          toEntityKey: "b1b2c3d4e5f60718",
          relationshipType: EntityRelationshipType.RunsOn,
        },
      ],
    });

    expect(made).toHaveLength(1);
    expect(made[0]!.source).toBe(EntitySource.Discovered);
    expect(made[0]!.lastSeenAt).toEqual(SEEN);
    expect(made[0]!.coarseLastSeenAt).toEqual(SEEN);
  });
});

describe("the prune's queries", () => {
  test("an item sweep: its type's discovered rows, narrowed by the coarse copy and decided by lastSeenAt, before one cutoff", () => {
    const query: Query<InventoryItem> = getStaleEntitiesQuery({
      entityType: EntityType.KubernetesPod,
      seenBefore: SEEN,
    });

    expect(Object.keys(query).sort()).toEqual([
      "coarseLastSeenAt",
      "entityType",
      "lastSeenAt",
      "source",
    ]);
    expect(query.entityType).toBe(EntityType.KubernetesPod);
    expect(query.source).toBe(EntitySource.Discovered);
    for (const column of ["coarseLastSeenAt", "lastSeenAt"] as const) {
      expect(sqlOf(query[column])).toMatch(/^\(column < :\w+\)$/);
      expect(cutoffOf(query[column])).toBe(SEEN);
    }
  });

  test("an edge sweep: discovered rows, narrowed and decided the same way", () => {
    const query: Query<InventoryItemRelationship> = getStaleRelationshipsQuery({
      seenBefore: SEEN,
    });

    expect(Object.keys(query).sort()).toEqual([
      "coarseLastSeenAt",
      "lastSeenAt",
      "source",
    ]);
    expect(query.source).toBe(EntitySource.Discovered);
    for (const column of ["coarseLastSeenAt", "lastSeenAt"] as const) {
      expect(sqlOf(query[column])).toMatch(/^\(column < :\w+\)$/);
      expect(cutoffOf(query[column])).toBe(SEEN);
    }
  });

  test("each serializes to column filters a DELETE can carry: nothing joined", () => {
    for (const [model, query] of [
      [
        InventoryItem,
        getStaleEntitiesQuery({
          entityType: EntityType.KubernetesPod,
          seenBefore: SEEN,
        }),
      ],
      [
        InventoryItemRelationship,
        getStaleRelationshipsQuery({ seenBefore: SEEN }),
      ],
    ] as const) {
      const serialized: Record<string, unknown> = QueryUtil.serializeQuery(
        model as never,
        query as never,
      ) as Record<string, unknown>;
      expect(Object.keys(serialized).sort()).toEqual(Object.keys(query).sort());
    }
  });
});

describe("the backfill's page", () => {
  test("the first page: the table's discovered rows seen and still without the copy, by id", () => {
    const statement: CoarseLastSeenAtBackfillStatement =
      buildCoarseLastSeenAtBackfillStatement({
        tableName: "InventoryItem",
        limit: 1000,
      });

    expect(statement.params).toEqual([1000, EntitySource.Discovered]);
    expect(statement.sql).toContain(`FROM "InventoryItem"`);
    expect(statement.sql).toContain(`WHERE "source" = $2`);
    expect(statement.sql).toContain(`AND "coarseLastSeenAt" IS NULL`);
    expect(statement.sql).toContain(`AND "lastSeenAt" IS NOT NULL`);
    expect(statement.sql).toContain(`ORDER BY "_id" ASC`);
    expect(statement.sql).not.toContain("$3");
    // Checked again on the row it writes: a bump that got there first wins.
    expect(statement.sql).toContain(`SET "coarseLastSeenAt" = r."lastSeenAt"`);
    expect(statement.sql).toContain(`AND r."coarseLastSeenAt" IS NULL`);
    // updatedAt is left alone: nothing about the row changed.
    expect(statement.sql).not.toContain("updatedAt");
  });

  test("the next page starts after the last id, and the limit is a whole number of at least one", () => {
    const statement: CoarseLastSeenAtBackfillStatement =
      buildCoarseLastSeenAtBackfillStatement({
        tableName: "InventoryItemRelationship",
        afterId: "00000000-0000-4000-8000-000000000999",
        limit: 0.5,
      });

    expect(statement.params).toEqual([
      1,
      EntitySource.Discovered,
      "00000000-0000-4000-8000-000000000999",
    ]);
    expect(statement.sql).toContain(`FROM "InventoryItemRelationship"`);
    expect(statement.sql).toContain(`AND "_id" > $3::uuid`);
  });

  test("its answer, as a page", () => {
    expect(
      readCoarseLastSeenAtBackfillPage([
        {
          read: 1000,
          written: 998,
          lastId: "00000000-0000-4000-8000-000000000999",
        },
      ]),
    ).toEqual({
      read: 1000,
      written: 998,
      lastId: "00000000-0000-4000-8000-000000000999",
    });
    expect(
      readCoarseLastSeenAtBackfillPage([{ read: 0, written: 0, lastId: null }]),
    ).toEqual({ read: 0, written: 0, lastId: undefined });
    expect(readCoarseLastSeenAtBackfillPage([])).toEqual({
      read: 0,
      written: 0,
      lastId: undefined,
    });
  });
});
