import InventoryItem from "../../../../Models/DatabaseModels/InventoryItem";
import InventoryItemRelationship from "../../../../Models/DatabaseModels/InventoryItemRelationship";
import OpenStackResource from "../../../../Models/DatabaseModels/OpenStackResource";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddInventoryCoarseLastSeenAt1809189400000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189400000-AddInventoryCoarseLastSeenAt";
import { SwapInventoryLastSeenIndexes1809189410000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189410000-SwapInventoryLastSeenIndexes";
import { DropOpenStackResourceLastSeenIndex1809189420000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189420000-DropOpenStackResourceLastSeenIndex";
import { SetOpenStackResourceFillfactor1809189430000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189430000-SetOpenStackResourceFillfactor";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  TableColumnMetadata,
  getTableColumn,
} from "../../../../Types/Database/TableColumn";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE INVENTORY'S "STILL HERE", A HOT UPDATE (#12217).
 *
 * The entity registry bumps the lastSeenAt of every inventory item and
 * relationship telemetry still reports, once in each five-minute window,
 * and an OpenStack scrape touches every part it still sees at least every
 * five minutes. An update that changes a column any index names cannot be
 * HOT, and lastSeenAt had an index of its own on all three tables. Four
 * migrations take it out:
 *
 *   - AddInventoryCoarseLastSeenAt adds coarseLastSeenAt, lastSeenAt a day
 *     at a time, to the items and the relationships;
 *   - SwapInventoryLastSeenIndexes builds the prune's index of it on each,
 *     partial to discovered rows, online, then drops lastSeenAt's;
 *   - DropOpenStackResourceLastSeenIndex drops the parts' lastSeenAt index:
 *     the age-out, whose cutoff is minutes old, reads a cloud's parts by its
 *     kinds instead;
 *   - SetOpenStackResourceFillfactor keeps half of every page of the parts
 *     free: a scrape rewrites them 500 to a statement, so a page needs room
 *     for a second version of every row on it. The inventory tables keep the
 *     default, as the registry bumps one row a statement, and the page is
 *     pruned between them.
 *
 * The first three were generated (and the schema drift check finds nothing
 * after them); the fourth was written by hand, as TypeORM does not model
 * storage parameters. Pure SQL-contract assertions against a fake
 * QueryRunner; OnlineDdl's own steps are recorded as "online: <statement>".
 * InventoryLastSeenWritesPostgres runs them, and measures the bumps.
 */

const ITEMS_INDEX: string = "IDX_b140d8433367b4777ccdc7b4f8";
const RELATIONSHIPS_INDEX: string = "IDX_0e23cedf8c8b956ffa7bc262d3";
const ITEMS_LAST_SEEN_INDEX: string = "IDX_f624a34cbb01fafd0bada7ae34";
const RELATIONSHIPS_LAST_SEEN_INDEX: string = "IDX_5ff147fc0c3c2d8c1c3cd4a945";
const PARTS_LAST_SEEN_INDEX: string = "IDX_654a3245ff88260f315f75afb1";
const DISCOVERED: string = `"source" = 'discovered'`;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
  isTransactionActive: boolean = true,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      statements.push(`online: ${statement}`);
    }) as never);
  }

  await run({
    isTransactionActive: isTransactionActive,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

function registeredNames(): Array<string> {
  return (SchemaMigrations as Array<unknown>).map((migration: unknown) => {
    return (migration as { name: string }).name;
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AddInventoryCoarseLastSeenAt1809189400000", () => {
  test("adds the column to both tables as the generator wrote it: a nullable timestamptz, no default, so nothing is rewritten", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddInventoryCoarseLastSeenAt1809189400000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "InventoryItem" ADD "coarseLastSeenAt" TIMESTAMP WITH TIME ZONE`,
      `ALTER TABLE "InventoryItemRelationship" ADD "coarseLastSeenAt" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("down() drops them, last first", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddInventoryCoarseLastSeenAt1809189400000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "InventoryItemRelationship" DROP COLUMN "coarseLastSeenAt"`,
      `ALTER TABLE "InventoryItem" DROP COLUMN "coarseLastSeenAt"`,
    ]);
  });

  test("runs in a transaction: adding a nullable column is instant", () => {
    expect(
      (
        new AddInventoryCoarseLastSeenAt1809189400000() as {
          transaction?: boolean;
        }
      ).transaction,
    ).not.toBe(false);
  });
});

describe("SwapInventoryLastSeenIndexes1809189410000", () => {
  test("runs outside a transaction, so every build and drop is online", () => {
    expect(new SwapInventoryLastSeenIndexes1809189410000().transaction).toBe(
      false,
    );
  });

  test("builds the coarse indexes first, then drops lastSeenAt's - through OnlineDdl only", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new SwapInventoryLastSeenIndexes1809189410000().up(runner);
      }, false),
    ).toEqual([
      `online: CREATE INDEX "${ITEMS_INDEX}" ON "InventoryItem" ("entityType", "coarseLastSeenAt") WHERE ${DISCOVERED}`,
      `online: CREATE INDEX "${RELATIONSHIPS_INDEX}" ON "InventoryItemRelationship" ("coarseLastSeenAt") WHERE ${DISCOVERED}`,
      `online: DROP INDEX "public"."${ITEMS_LAST_SEEN_INDEX}"`,
      `online: DROP INDEX "public"."${RELATIONSHIPS_LAST_SEEN_INDEX}"`,
    ]);
  });

  test("OnlineDdl reads each build as one it can run concurrently, on its table, its predicate kept", () => {
    const builds: Array<[string, string, string]> = [
      [
        `CREATE INDEX "${ITEMS_INDEX}" ON "InventoryItem" ("entityType", "coarseLastSeenAt") WHERE ${DISCOVERED}`,
        `"InventoryItem"`,
        `("entityType", "coarseLastSeenAt") WHERE ${DISCOVERED}`,
      ],
      [
        `CREATE INDEX "${RELATIONSHIPS_INDEX}" ON "InventoryItemRelationship" ("coarseLastSeenAt") WHERE ${DISCOVERED}`,
        `"InventoryItemRelationship"`,
        `("coarseLastSeenAt") WHERE ${DISCOVERED}`,
      ],
    ];

    for (const [statement, table, tail] of builds) {
      const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(statement);
      expect(parsed.quotedTable).toBe(table);
      expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY IF NOT EXISTS");
      expect(parsed.build).toContain(tail);
    }
  });

  test("down() puts lastSeenAt's indexes back, as the generator wrote them, before the coarse ones go", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new SwapInventoryLastSeenIndexes1809189410000().down(runner);
      }),
    ).toEqual([
      `CREATE INDEX "${RELATIONSHIPS_LAST_SEEN_INDEX}" ON "InventoryItemRelationship" ("lastSeenAt") `,
      `CREATE INDEX "${ITEMS_LAST_SEEN_INDEX}" ON "InventoryItem" ("lastSeenAt") `,
      `online: DROP INDEX "public"."${RELATIONSHIPS_INDEX}"`,
      `online: DROP INDEX "public"."${ITEMS_INDEX}"`,
    ]);
  });
});

describe("DropOpenStackResourceLastSeenIndex1809189420000", () => {
  test("runs outside a transaction, and drops lastSeenAt's index online - and nothing else", async () => {
    expect(
      new DropOpenStackResourceLastSeenIndex1809189420000().transaction,
    ).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new DropOpenStackResourceLastSeenIndex1809189420000().up(runner);
      }, false),
    ).toEqual([`online: DROP INDEX "public"."${PARTS_LAST_SEEN_INDEX}"`]);
  });

  test("down() puts it back as the generator wrote it", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new DropOpenStackResourceLastSeenIndex1809189420000().down(
          runner,
        );
      }),
    ).toEqual([
      `CREATE INDEX "${PARTS_LAST_SEEN_INDEX}" ON "OpenStackResource" ("lastSeenAt") `,
    ]);
  });
});

describe("every name is the one TypeORM gives the index, so the drift check generates nothing", () => {
  test("the coarse indexes, and the ones they replace", () => {
    const naming: DefaultNamingStrategy = new DefaultNamingStrategy();

    expect(
      naming.indexName(
        "InventoryItem",
        ["entityType", "coarseLastSeenAt"],
        DISCOVERED,
      ),
    ).toBe(ITEMS_INDEX);
    expect(
      naming.indexName(
        "InventoryItemRelationship",
        ["coarseLastSeenAt"],
        DISCOVERED,
      ),
    ).toBe(RELATIONSHIPS_INDEX);
    expect(naming.indexName("InventoryItem", ["lastSeenAt"])).toBe(
      ITEMS_LAST_SEEN_INDEX,
    );
    expect(naming.indexName("InventoryItemRelationship", ["lastSeenAt"])).toBe(
      RELATIONSHIPS_LAST_SEEN_INDEX,
    );
    expect(naming.indexName("OpenStackResource", ["lastSeenAt"])).toBe(
      PARTS_LAST_SEEN_INDEX,
    );
  });
});

describe("SetOpenStackResourceFillfactor1809189430000", () => {
  test("keeps half of every page of the parts free - and does nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new SetOpenStackResourceFillfactor1809189430000().up(runner);
      }),
    ).toEqual([`ALTER TABLE "OpenStackResource" SET (fillfactor = 50)`]);
  });

  test("down() gives the table the default back", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new SetOpenStackResourceFillfactor1809189430000().down(runner);
      }),
    ).toEqual([`ALTER TABLE "OpenStackResource" RESET (fillfactor)`]);
  });

  test("leaves the inventory tables alone: the registry's bumps, a row a statement, are HOT at the default", async () => {
    const migration: SetOpenStackResourceFillfactor1809189430000 =
      new SetOpenStackResourceFillfactor1809189430000();
    const statements: Array<string> = [
      ...(await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      })),
      ...(await statementsOf((runner: QueryRunner) => {
        return migration.down(runner);
      })),
    ];

    for (const statement of statements) {
      expect(statement).not.toContain("Inventory");
    }
  });

  test("every statement only sets a storage parameter: SHARE UPDATE EXCLUSIVE, no rewrite", async () => {
    const migration: SetOpenStackResourceFillfactor1809189430000 =
      new SetOpenStackResourceFillfactor1809189430000();
    const statements: Array<string> = [
      ...(await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      })),
      ...(await statementsOf((runner: QueryRunner) => {
        return migration.down(runner);
      })),
    ];

    expect(statements).toHaveLength(2);
    for (const statement of statements) {
      expect(statement).toMatch(
        /^ALTER TABLE "OpenStackResource" (SET \(fillfactor = \d+\)|RESET \(fillfactor\))$/,
      );
    }
  });

  test("runs in a transaction: setting a storage parameter rewrites nothing", () => {
    expect(
      (
        new SetOpenStackResourceFillfactor1809189430000() as {
          transaction?: boolean;
        }
      ).transaction,
    ).not.toBe(false);
  });
});

describe("the four, registered", () => {
  test("each once, in order, after the migrations before them, and named for its class", () => {
    const names: Array<string> = registeredNames();
    const order: Array<string> = [
      "AddInventoryCoarseLastSeenAt1809189400000",
      "SwapInventoryLastSeenIndexes1809189410000",
      "DropOpenStackResourceLastSeenIndex1809189420000",
      "SetOpenStackResourceFillfactor1809189430000",
    ];

    for (const name of order) {
      expect(
        names.filter((candidate: string): boolean => {
          return candidate === name;
        }),
      ).toHaveLength(1);
    }
    for (let index: number = 1; index < order.length; index++) {
      expect(names.indexOf(order[index - 1]!)).toBeLessThan(
        names.indexOf(order[index]!),
      );
    }
    expect(names.indexOf(order[0]!)).toBeGreaterThan(
      names.indexOf("IndexIncidentEpisodePublicNotesStillToTell1809189250000"),
    );

    expect(new AddInventoryCoarseLastSeenAt1809189400000().name).toBe(order[0]);
    expect(new SwapInventoryLastSeenIndexes1809189410000().name).toBe(order[1]);
    expect(new DropOpenStackResourceLastSeenIndex1809189420000().name).toBe(
      order[2],
    );
    expect(new SetOpenStackResourceFillfactor1809189430000().name).toBe(
      order[3],
    );
  });
});

describe("the models say the same", () => {
  function declaredIndexes(model: typeof BaseModel): Array<IndexMetadataArgs> {
    return getMetadataArgsStorage().indices.filter(
      (index: IndexMetadataArgs): boolean => {
        return index.target === model;
      },
    );
  }

  function columnsOf(index: IndexMetadataArgs): Array<string> {
    return Array.isArray(index.columns) ? (index.columns as Array<string>) : [];
  }

  test("the prune's indexes hold coarseLastSeenAt of discovered rows", () => {
    const items: Array<IndexMetadataArgs> = declaredIndexes(
      InventoryItem,
    ).filter((index: IndexMetadataArgs): boolean => {
      return columnsOf(index).includes("coarseLastSeenAt");
    });
    expect(
      items.map((index: IndexMetadataArgs) => {
        return { columns: columnsOf(index), where: index.where };
      }),
    ).toEqual([
      { columns: ["entityType", "coarseLastSeenAt"], where: DISCOVERED },
    ]);

    const relationships: Array<IndexMetadataArgs> = declaredIndexes(
      InventoryItemRelationship,
    ).filter((index: IndexMetadataArgs): boolean => {
      return columnsOf(index).includes("coarseLastSeenAt");
    });
    expect(
      relationships.map((index: IndexMetadataArgs) => {
        return { columns: columnsOf(index), where: index.where };
      }),
    ).toEqual([{ columns: ["coarseLastSeenAt"], where: DISCOVERED }]);
  });

  // A column's own @Index() is recorded with that column as its columns.
  test("no index of the three names lastSeenAt, in its columns or its predicate", () => {
    for (const model of [
      InventoryItem,
      InventoryItemRelationship,
      OpenStackResource,
    ]) {
      expect(declaredIndexes(model).length).toBeGreaterThan(0);

      for (const index of declaredIndexes(model)) {
        expect(columnsOf(index)).not.toContain("lastSeenAt");
        expect(index.where || "").not.toContain("lastSeenAt");
      }
    }
  });

  test("coarseLastSeenAt is a nullable timestamptz the server alone reads and writes", () => {
    for (const model of [InventoryItem, InventoryItemRelationship]) {
      const column: ColumnMetadataArgs | undefined =
        getMetadataArgsStorage().columns.find(
          (candidate: ColumnMetadataArgs): boolean => {
            return (
              candidate.target === model &&
              candidate.propertyName === "coarseLastSeenAt"
            );
          },
        );

      expect(column?.options.nullable).toBe(true);
      expect(column?.options.type).toBe("timestamptz");
      expect(column?.options.default).toBeUndefined();

      const metadata: TableColumnMetadata = getTableColumn(
        new model(),
        "coarseLastSeenAt",
      );
      expect(metadata.hideColumnInDocumentation).toBe(true);
      expect(metadata.required).toBeFalsy();

      const access: unknown = new model().getColumnAccessControlFor(
        "coarseLastSeenAt",
      );
      expect(access).toMatchObject({ create: [], read: [], update: [] });
    }
  });
});
