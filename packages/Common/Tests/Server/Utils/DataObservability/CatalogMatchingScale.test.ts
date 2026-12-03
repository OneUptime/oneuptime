import { describe, expect, test } from "@jest/globals";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import { DbtResourceType } from "../../../../Types/DataObservability/DbtArtifact";
import {
  DataAssetAccessKind,
  getAccessKindOfOperation,
  normalizeOperation,
} from "../../../../Types/DataObservability/DataAssetUsage";
import { DbtTable } from "../../../../Server/Utils/DataObservability/DbtArtifacts";
import DbtIngest from "../../../../Server/Utils/DataObservability/DbtIngest";
import { matchDataset } from "../../../../Server/Utils/DataObservability/DatasetMatching";
import { ProjectCatalog } from "../../../../Server/Utils/DataObservability/OpenLineageIngest";
import {
  CollectionName,
  findUsageAsset,
  findUsageStore,
  getStoreKindOfDbSystem,
  getUsageAssetIndex,
  getUsageAssetPositions,
  indexUsageLists,
  matchSpanTableUsage,
  parseCollectionName,
  parseMongoCollectionName,
  readNamespaceDatabase,
  SERVER_WIDE_STORE_KINDS,
  SpanTableUsageRow,
  TableUsageMatch,
  UsageAsset,
  UsageStore,
} from "../../../../Server/Utils/DataObservability/TableUsageMatching";
import {
  ComparedRuns,
  FastestRun,
  fastestRun,
  fastestRunsCompared,
  measureSlowdown,
} from "../../../Helpers/FastestRun";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";

/*
 * A catalog is matched against many times over - each dataset of an
 * OpenLineage event, each table of a dbt manifest, each span row of a
 * discovery - and each match used to read every table and every store of
 * the project (#12282). It now looks them up in indexes of its lists,
 * built once: the same table and store as before for every question, a
 * match that costs the same whatever the catalog's size, and a
 * 20,000-table dbt manifest matched against 50,000 tables in under 200 ms
 * of CPU.
 */

/*
 * findUsageStore and findUsageAsset as they were before #12282, every store
 * and every table read for each match: what the indexes must agree with.
 */
const DEFAULT_SCHEMAS: Readonly<Partial<Record<DataStoreKind, string>>> = {
  [DataStoreKind.PostgreSql]: "public",
  [DataStoreKind.SqlServer]: "dbo",
  [DataStoreKind.AwsRedshiftCluster]: "public",
  [DataStoreKind.Snowflake]: "public",
};

function normalizeName(value: string): string {
  return value.trim().toLowerCase();
}

function normalizeHost(value: string | null): string {
  return (value || "").trim().toLowerCase().replace(/:\d+$/, "");
}

function findUsageStoreByScan(data: {
  row: SpanTableUsageRow;
  stores: ReadonlyArray<UsageStore>;
}): UsageStore | null {
  const kind: DataStoreKind | null = getStoreKindOfDbSystem(data.row.dbSystem);

  if (!kind) {
    return null;
  }

  const ofKind: Array<UsageStore> = data.stores.filter((store: UsageStore) => {
    return store.kind === kind;
  });
  const database: string | null = readNamespaceDatabase(data.row.dbNamespace);

  if (!database) {
    return ofKind.length === 1 ? ofKind[0]! : null;
  }

  const named: Array<UsageStore> = ofKind.filter((store: UsageStore) => {
    if (store.databaseName === null) {
      return SERVER_WIDE_STORE_KINDS.includes(kind);
    }

    return normalizeName(store.databaseName) === database;
  });

  if (named.length <= 1) {
    return named[0] || null;
  }

  const host: string = normalizeHost(data.row.serverAddress);

  if (!host) {
    return null;
  }

  const onHost: Array<UsageStore> = named.filter((store: UsageStore) => {
    return normalizeHost(store.serverAddress) === host;
  });

  return onHost.length === 1 ? onHost[0]! : null;
}

function findUsageAssetByScan(data: {
  store: UsageStore;
  collection: CollectionName;
  assets: ReadonlyArray<UsageAsset>;
}): UsageAsset | null {
  const sameName: Array<UsageAsset> = data.assets.filter(
    (asset: UsageAsset) => {
      return (
        asset.dataStoreId === data.store.dataStoreId &&
        normalizeName(asset.name) === data.collection.table
      );
    },
  );

  if (data.collection.schema) {
    return (
      sameName.find((asset: UsageAsset) => {
        return normalizeName(asset.schemaName) === data.collection.schema;
      }) || null
    );
  }

  if (sameName.length <= 1) {
    return sameName[0] || null;
  }

  const defaultSchema: string | undefined =
    DEFAULT_SCHEMAS[data.store.kind] ||
    (data.store.databaseName
      ? normalizeName(data.store.databaseName)
      : undefined);

  return (
    sameName.find((asset: UsageAsset) => {
      return (
        defaultSchema !== undefined &&
        normalizeName(asset.schemaName) === defaultSchema
      );
    }) || null
  );
}

// matchSpanTableUsage as it was before #12282, on the two reads above.
function matchSpanTableUsageByScan(data: {
  row: SpanTableUsageRow;
  stores: ReadonlyArray<UsageStore>;
  assets: ReadonlyArray<UsageAsset>;
}): TableUsageMatch | null {
  const operation: string | null = normalizeOperation(data.row.operation);
  const accessKind: DataAssetAccessKind | null =
    getAccessKindOfOperation(operation);

  if (!operation || !accessKind) {
    return null;
  }

  const store: UsageStore | null = findUsageStoreByScan({
    row: data.row,
    stores: data.stores,
  });

  if (!store) {
    return null;
  }

  const parsedCollection: CollectionName | null =
    store.kind === DataStoreKind.MongoDb
      ? parseMongoCollectionName(data.row)
      : parseCollectionName(data.row.collection);

  if (!parsedCollection) {
    return null;
  }

  const collection: CollectionName =
    parsedCollection.schema === null &&
    (store.kind === DataStoreKind.MySql ||
      store.kind === DataStoreKind.ClickHouse)
      ? {
          schema: readNamespaceDatabase(data.row.dbNamespace),
          table: parsedCollection.table,
        }
      : parsedCollection;

  const asset: UsageAsset | null = findUsageAssetByScan({
    store,
    collection,
    assets: data.assets,
  });

  return asset ? { asset, accessKind, operation } : null;
}

function pick<T>(random: SeededRandom, values: ReadonlyArray<T>): T {
  return values[random(values.length)]!;
}

const KINDS: ReadonlyArray<DataStoreKind> = [
  DataStoreKind.PostgreSql,
  DataStoreKind.MySql,
  DataStoreKind.SqlServer,
  DataStoreKind.Snowflake,
  DataStoreKind.ClickHouse,
  DataStoreKind.MongoDb,
  DataStoreKind.AwsRedshiftCluster,
];
const SYSTEMS: ReadonlyArray<string> = [
  "postgresql",
  "mysql",
  "microsoft.sql_server",
  "snowflake",
  "clickhouse",
  "mongodb",
  "redshift",
  "oracle",
];
const TABLES: ReadonlyArray<string> = [
  "orders",
  "customers",
  "payments",
  "events",
  "order_items",
  "accounts",
];
// The same names as a catalog may keep them: any case, spaces around.
const SPELLINGS: ReadonlyArray<(name: string) => string> = [
  (name: string): string => {
    return name;
  },
  (name: string): string => {
    return name.toUpperCase();
  },
  (name: string): string => {
    return ` ${name}`;
  },
  (name: string): string => {
    return `${name[0]!.toUpperCase()}${name.slice(1)} `;
  },
];
const SCHEMAS: ReadonlyArray<string> = [
  "public",
  "PUBLIC",
  "dbo",
  "orders",
  "analytics",
  "raw",
  "",
  " Raw",
];

/*
 * A catalog whose stores share kinds, databases and hosts, and whose
 * tables share names across stores and schemas, in any spelling.
 */
function randomCatalog(random: SeededRandom): {
  stores: Array<UsageStore>;
  assets: Array<UsageAsset>;
} {
  const stores: Array<UsageStore> = [];

  for (let index: number = 0; index < 10; index++) {
    stores.push({
      dataStoreId: `store-${index}`,
      kind: pick(random, KINDS),
      databaseName: pick(random, [null, "orders", "Orders ", "analytics"]),
      serverAddress: pick(random, [null, "db-1", "DB-2:5432", " db-1"]),
    });
  }

  const assets: Array<UsageAsset> = [];

  for (let index: number = 0; index < 400; index++) {
    assets.push({
      dataAssetId: `asset-${index}`,
      // A table of a store the catalog does not list, now and then.
      dataStoreId:
        random(20) === 0 ? "store-gone" : pick(random, stores).dataStoreId,
      schemaName: pick(random, SCHEMAS),
      name: pick(random, SPELLINGS)(pick(random, TABLES)),
    });
  }

  return { stores, assets };
}

function randomRow(random: SeededRandom): SpanTableUsageRow {
  return {
    serviceId: "service",
    dbSystem: pick(random, SYSTEMS),
    dbNamespace: pick(random, [
      "",
      "orders",
      "ORDERS",
      "analytics",
      "x|orders",
    ]),
    serverAddress: pick(random, ["", "db-1", "db-2", "DB-1:3306"]),
    collection: pick(random, [
      "orders",
      "public.orders",
      "[dbo].[customers]",
      "raw.events",
      "Payments",
      "analytics.accounts",
    ]),
    operation: pick(random, ["SELECT", "INSERT", "UPDATE", "VACUUM"]),
    callCount: 1,
    errorCount: 0,
    lastSeenAt: new Date(0),
  };
}

describe("a catalog's lists, indexed", () => {
  test("a table looked up is the very table a read of every table finds, for any store, schema and name", () => {
    const random: SeededRandom = seededRandom(12282);
    const mismatches: Array<string> = [];
    let found: number = 0;

    for (let round: number = 0; round < 20; round++) {
      const { stores, assets } = randomCatalog(random);

      for (let question: number = 0; question < 150; question++) {
        const store: UsageStore = pick(random, stores);
        const collection: CollectionName = {
          schema: pick(random, [
            null,
            "public",
            "dbo",
            "orders",
            "raw",
            "analytics",
          ]),
          table: pick(random, [...TABLES, "missing"]),
        };
        const expected: UsageAsset | null = findUsageAssetByScan({
          store,
          collection,
          assets,
        });

        if (findUsageAsset({ store, collection, assets }) !== expected) {
          mismatches.push(
            `${round}/${question}: ${JSON.stringify({ store, collection })}`,
          );
        }

        if (expected) {
          found++;
        }
      }
    }

    expect(mismatches).toEqual([]);
    // Most questions have an answer, so the agreement says something.
    expect(found).toBeGreaterThan(1200);
  });

  test("a store looked up is the very store a read of every store finds, for any engine, database and host", () => {
    const random: SeededRandom = seededRandom(122821);
    const mismatches: Array<string> = [];
    let found: number = 0;

    for (let round: number = 0; round < 20; round++) {
      const { stores } = randomCatalog(random);

      for (let question: number = 0; question < 150; question++) {
        const row: SpanTableUsageRow = randomRow(random);
        const expected: UsageStore | null = findUsageStoreByScan({
          row,
          stores,
        });

        if (findUsageStore({ row, stores }) !== expected) {
          mismatches.push(`${round}/${question}: ${JSON.stringify(row)}`);
        }

        if (expected) {
          found++;
        }
      }
    }

    expect(mismatches).toEqual([]);
    expect(found).toBeGreaterThan(600);
  });

  test("a span row is matched to the same table, as the same access, as before", () => {
    const random: SeededRandom = seededRandom(122822);
    const mismatches: Array<string> = [];
    let matched: number = 0;

    for (let round: number = 0; round < 20; round++) {
      const { stores, assets } = randomCatalog(random);

      for (let question: number = 0; question < 150; question++) {
        const row: SpanTableUsageRow = randomRow(random);
        const before: TableUsageMatch | null = matchSpanTableUsageByScan({
          row,
          stores,
          assets,
        });
        const match: TableUsageMatch | null = matchSpanTableUsage({
          row,
          stores,
          assets,
        });

        if (
          (match?.asset || null) !== (before?.asset || null) ||
          match?.accessKind !== before?.accessKind ||
          match?.operation !== before?.operation
        ) {
          mismatches.push(`${round}/${question}: ${JSON.stringify(row)}`);
        }

        if (match) {
          matched++;
        }
      }
    }

    expect(mismatches).toEqual([]);
    expect(matched).toBeGreaterThan(90);
  });

  test("a list is indexed once, and again once its length changed", () => {
    const assets: Array<UsageAsset> = [
      {
        dataAssetId: "asset-orders",
        dataStoreId: "store-orders",
        schemaName: "public",
        name: "Orders",
      },
    ];
    const stores: Array<UsageStore> = [
      {
        dataStoreId: "store-orders",
        kind: DataStoreKind.PostgreSql,
        databaseName: "orders",
        serverAddress: null,
      },
    ];
    const row: SpanTableUsageRow = {
      ...randomRow(seededRandom(1)),
      dbSystem: "postgresql",
      dbNamespace: "inventory",
    };

    expect(getUsageAssetIndex(assets)).toBe(getUsageAssetIndex(assets));
    expect(
      findUsageAsset({
        store: stores[0]!,
        collection: { schema: null, table: "customers" },
        assets,
      }),
    ).toBe(null);
    expect(findUsageStore({ row, stores })).toBe(null);

    assets.push({
      dataAssetId: "asset-customers",
      dataStoreId: "store-orders",
      schemaName: "public",
      name: "customers",
    });
    stores.push({
      dataStoreId: "store-inventory",
      kind: DataStoreKind.PostgreSql,
      databaseName: "inventory",
      serverAddress: null,
    });

    expect(
      findUsageAsset({
        store: stores[0]!,
        collection: { schema: null, table: "customers" },
        assets,
      })?.dataAssetId,
    ).toBe("asset-customers");
    expect(findUsageStore({ row, stores })?.dataStoreId).toBe(
      "store-inventory",
    );
  });

  test("each table's place in its list, by id: the first for an id listed twice", () => {
    const table: (id: string) => UsageAsset = (id: string): UsageAsset => {
      return {
        dataAssetId: id,
        dataStoreId: "store",
        schemaName: "public",
        name: id,
      };
    };
    const assets: Array<UsageAsset> = [
      table("a"),
      table("b"),
      table("a"),
      table("c"),
    ];

    expect(Array.from(getUsageAssetPositions(assets).entries())).toEqual([
      ["a", 0],
      ["b", 1],
      ["c", 3],
    ]);
    expect(getUsageAssetPositions(assets)).toBe(getUsageAssetPositions(assets));
  });

  test("a table with no name, or a store that says nothing of its database, fails nothing", () => {
    const assets: Array<UsageAsset> = [
      {
        dataAssetId: "asset-unnamed",
        dataStoreId: "store-other",
        schemaName: "public",
        name: undefined as unknown as string,
      },
      {
        dataAssetId: "asset-orders",
        dataStoreId: "store-orders",
        schemaName: "public",
        name: "orders",
      },
    ];
    const stores: Array<UsageStore> = [
      {
        dataStoreId: "store-other",
        kind: DataStoreKind.MySql,
        databaseName: undefined as unknown as null,
        serverAddress: null,
      },
      {
        dataStoreId: "store-orders",
        kind: DataStoreKind.PostgreSql,
        databaseName: "orders",
        serverAddress: null,
      },
    ];

    expect(
      findUsageAsset({
        store: stores[1]!,
        collection: { schema: "public", table: "orders" },
        assets,
      })?.dataAssetId,
    ).toBe("asset-orders");
    expect(
      findUsageStore({
        row: {
          ...randomRow(seededRandom(2)),
          dbSystem: "postgresql",
          dbNamespace: "orders",
        },
        stores,
      })?.dataStoreId,
    ).toBe("store-orders");
  });
});

describe("a dbt manifest of 20,000 tables against 50,000 watched ones", () => {
  // Twenty warehouse databases, each its own store, two and a half thousand tables apiece.
  const STORES: number = 20;
  const ASSETS: number = 50_000;
  const MANIFEST_TABLES: number = 20_000;

  // The CPU time this thread has used: the event loop's, not the collector's or the compiler's threads.
  const cpuNow: () => number = (): number => {
    const usage: NodeJS.CpuUsage =
      typeof process.threadCpuUsage === "function"
        ? process.threadCpuUsage()
        : process.cpuUsage();

    return (usage.user + usage.system) / 1000;
  };

  function catalogOf(): ProjectCatalog {
    const stores: Array<UsageStore> = [];
    const assets: Array<UsageAsset> = [];

    for (let index: number = 0; index < STORES; index++) {
      stores.push({
        dataStoreId: `store-${index}`,
        kind: DataStoreKind.Snowflake,
        databaseName: `WAREHOUSE_${index}`,
        serverAddress: `account-${index}.snowflakecomputing.com`,
      });
    }

    // As Snowflake keeps them: upper case.
    for (let index: number = 0; index < ASSETS; index++) {
      assets.push({
        dataAssetId: `asset-${index}`,
        dataStoreId: `store-${index % STORES}`,
        schemaName: index % 2 === 0 ? "ANALYTICS" : "RAW",
        name: `TABLE_${index}`,
      });
    }

    return { stores, assets, storeNames: new Map() };
  }

  // Three in four name a watched table; the rest a table OneUptime does not watch.
  function manifestTables(): Array<DbtTable> {
    const tables: Array<DbtTable> = [];

    for (let index: number = 0; index < MANIFEST_TABLES; index++) {
      const watched: number = index * 2;

      tables.push({
        uniqueId: `model.shop.model_${index}`,
        resourceType: DbtResourceType.Model,
        name: `model_${index}`,
        database: `warehouse_${watched % STORES}`,
        schema: "analytics",
        relation: index % 4 !== 3 ? `table_${watched}` : `unwatched_${index}`,
        description: null,
        tags: [],
        owner: null,
        materialized: "table",
        packageName: "shop",
        path: null,
        dependsOn: [],
      });
    }

    return tables;
  }

  // What each table of the manifest is: the watched table it names, or nothing.
  function expectedMatches(): Array<string | null> {
    const expected: Array<string | null> = [];

    for (let index: number = 0; index < MANIFEST_TABLES; index++) {
      expected.push(index % 4 !== 3 ? `asset-${index * 2}` : null);
    }

    return expected;
  }

  // DbtIngest's own match of one table: the dbt upload's.
  const matchTable: (
    table: DbtTable,
    catalog: ProjectCatalog,
  ) => UsageAsset | null = (
    table: DbtTable,
    catalog: ProjectCatalog,
  ): UsageAsset | null => {
    return (
      DbtIngest as unknown as {
        matchTable: (
          adapterType: string | null,
          table: DbtTable,
          catalog: ProjectCatalog,
        ) => UsageAsset | null;
      }
    ).matchTable("snowflake", table, catalog);
  };

  test("matches every table in under 200 ms of CPU, once the catalog is read and indexed", () => {
    const catalog: ProjectCatalog = catalogOf();
    const tables: Array<DbtTable> = manifestTables();

    // As OpenLineageIngest.readCatalog does.
    indexUsageLists(catalog);

    const matched: FastestRun<Array<string | null>> = fastestRun({
      run: (): Array<string | null> => {
        return tables.map((table: DbtTable): string | null => {
          return matchTable(table, catalog)?.dataAssetId || null;
        });
      },
      limitInMs: 200,
      now: cpuNow,
      slowdown: (): number => {
        return measureSlowdown(cpuNow);
      },
    });

    expect(matched.inMs).toBeLessThan(200);
    expect(matched.result).toEqual(expectedMatches());
  });

  test("indexes the catalog as it is read in under 200 ms of CPU", () => {
    const catalog: ProjectCatalog = catalogOf();

    const indexed: FastestRun<number> = fastestRun({
      // New lists each attempt: a list is indexed once.
      run: (): number => {
        const assets: Array<UsageAsset> = [...catalog.assets];

        indexUsageLists({ stores: [...catalog.stores], assets });

        return getUsageAssetIndex(assets).length;
      },
      limitInMs: 200,
      now: cpuNow,
      slowdown: (): number => {
        return measureSlowdown(cpuNow);
      },
    });

    expect(indexed.inMs).toBeLessThan(200);
    expect(indexed.result).toBe(ASSETS);
  });

  test("a match costs the same whatever the catalog's size, where it read every table before", () => {
    const catalog: ProjectCatalog = catalogOf();
    const tables: Array<DbtTable> = manifestTables().slice(0, 100);
    const questions: Array<{ store: UsageStore; collection: CollectionName }> =
      tables.map((table: DbtTable) => {
        return {
          store: catalog.stores.find((store: UsageStore) => {
            return normalizeName(store.databaseName!) === table.database;
          })!,
          collection: { schema: "analytics", table: table.relation },
        };
      });

    indexUsageLists(catalog);

    const runs: ComparedRuns<number, number> = fastestRunsCompared({
      first: (): number => {
        return questions.filter(
          (question: { store: UsageStore; collection: CollectionName }) => {
            return findUsageAssetByScan({
              ...question,
              assets: catalog.assets,
            });
          },
        ).length;
      },
      second: (): number => {
        return questions.filter(
          (question: { store: UsageStore; collection: CollectionName }) => {
            return findUsageAsset({ ...question, assets: catalog.assets });
          },
        ).length;
      },
      now: cpuNow,
    });

    expect(runs.second.result).toBe(runs.first.result);
    expect(runs.second.inMs * 20).toBeLessThan(runs.first.inMs);
  });

  test("matches as a read of every table did, table for table", () => {
    const catalog: ProjectCatalog = catalogOf();
    const tables: Array<DbtTable> = manifestTables();
    const expected: Array<string | null> = expectedMatches();

    // Every 100th table: a read of all 50,000 for each is slow by design.
    for (let index: number = 0; index < tables.length; index += 100) {
      const table: DbtTable = tables[index]!;
      const store: UsageStore = catalog.stores.find((candidate: UsageStore) => {
        return normalizeName(candidate.databaseName!) === table.database;
      })!;
      const before: UsageAsset | null = findUsageAssetByScan({
        store,
        collection: { schema: "analytics", table: table.relation },
        assets: catalog.assets,
      });

      expect(before?.dataAssetId || null).toBe(expected[index]);
      expect(matchTable(table, catalog)).toBe(before);
      expect(
        matchDataset({
          dataset: {
            namespace: "snowflake://",
            name: `${table.database}.${table.schema}.${table.relation}`,
          },
          stores: catalog.stores,
          assets: catalog.assets,
        }),
      ).toBe(before);
    }
  });
});
