import {
  DATABASE_ENGINE_STORE_KINDS,
  DataStoreKind,
} from "../../../Types/DataSecurity/DataStoreKind";
import {
  DataAssetAccessKind,
  getAccessKindOfOperation,
  normalizeOperation,
} from "../../../Types/DataObservability/DataAssetUsage";

/*
 * WHICH TABLE A DATABASE SPAN TOUCHED.
 *
 * Spans name a database and a table the way the application sees them:
 * db.system.name (postgresql, mysql, microsoft.sql_server...), db.namespace
 * (the database, "instance|database" for SQL Server), db.collection.name
 * ("orders", "public.orders", "[dbo].[orders]") and server.address. A
 * collection names the database it reads (TableHealthSnapshot.target), so a
 * span is tied to a table when:
 *
 *  - its system is the store's engine;
 *  - its database is the store's database - or, with no database on the
 *    span, the store is the project's only one of that engine;
 *  - when two stores share the database's name (production and staging
 *    both call theirs "orders"), its server address is one store's;
 *  - its table is one of the store's, by schema when the span names one,
 *    else by name alone, the engine's default schema winning a tie.
 *
 * Anything less certain is left out: a service missing from a table's page
 * is better than a staging service listed as writing production.
 */

// The span's view of one call, grouped: what discovery reads back from ClickHouse.
export interface SpanTableUsageRow {
  serviceId: string;
  dbSystem: string;
  dbNamespace: string;
  serverAddress: string;
  collection: string;
  operation: string;
  callCount: number;
  errorCount: number;
  lastSeenAt: Date;
}

// A store table health reads, with the database its collection named.
export interface UsageStore {
  dataStoreId: string;
  kind: DataStoreKind;
  databaseName: string | null;
  serverAddress: string | null;
}

export interface UsageAsset {
  dataAssetId: string;
  dataStoreId: string;
  schemaName: string;
  name: string;
  /*
   * A Dataverse table's entity set name, as its collection keeps it: what
   * Power BI's OData connectors name it by (#9696). Unset for other
   * engines, and for a table no collection has said one of yet.
   */
  entitySetName?: string | null | undefined;
}

export interface TableUsageMatch {
  asset: UsageAsset;
  accessKind: DataAssetAccessKind;
  operation: string;
}

export interface CollectionName {
  schema: string | null;
  table: string;
}

// The longest identifier part kept; a table name is never this long.
const MAX_IDENTIFIER_LENGTH: number = 240;

// Quoted parts of a name, which may hold anything.
const QUOTED_PARTS: RegExp = /"[^"]*"|`[^`]*`|\[[^\]]*\]/g;

// Outside quotes, a list, a call or an alias: not one plain name.
const NOT_A_NAME: RegExp = /[\s,()]/;

// Names the new semantic conventions use that the Database product's map does not.
const EXTRA_SYSTEM_KINDS: Readonly<Record<string, DataStoreKind>> = {
  "microsoft.sql_server": DataStoreKind.SqlServer,
  "azure.sql_server": DataStoreKind.SqlServer,
  redshift: DataStoreKind.AwsRedshiftCluster,
  "aws.redshift": DataStoreKind.AwsRedshiftCluster,
  snowflake: DataStoreKind.Snowflake,
  bigquery: DataStoreKind.GcpBigQueryDataset,
  "gcp.bigquery": DataStoreKind.GcpBigQueryDataset,
  clickhouse: DataStoreKind.ClickHouse,
  databricks: DataStoreKind.Databricks,
  athena: DataStoreKind.AwsAthena,
  "aws.athena": DataStoreKind.AwsAthena,
};

// The kinds whose schema is their database, so a store with no database name reads every accessible one.
export const SERVER_WIDE_STORE_KINDS: ReadonlyArray<DataStoreKind> = [
  DataStoreKind.MongoDb,
  DataStoreKind.MySql,
  DataStoreKind.ClickHouse,
];

// The schema a table is in when a statement names it alone.
const DEFAULT_SCHEMAS: Readonly<Partial<Record<DataStoreKind, string>>> = {
  [DataStoreKind.PostgreSql]: "public",
  [DataStoreKind.SqlServer]: "dbo",
  [DataStoreKind.AwsRedshiftCluster]: "public",
  [DataStoreKind.Snowflake]: "public",
};

function normalizeName(value: string): string {
  return value.trim().toLowerCase();
}

/*
 * INDEXES OF A CATALOG'S LISTS (#12282).
 *
 * A catalog is matched against many times over - each dataset of an
 * OpenLineage event, each table of a dbt manifest, each span row of a
 * discovery - and each match used to read every table of the project,
 * trimming and lowering the name of each in the store, and every store: a
 * 2,000-model dbt project against 20,000 tables was 40 million steps on the
 * event loop. Each list is now indexed the way it is matched: the tables
 * by store and by name, the stores by kind and by database. An index is
 * built the first time its list is matched against, and kept with the list
 * (a WeakMap: let go with it). A list is never changed once read
 * (ProjectCatalog); one whose length changed all the same is indexed again.
 */
export interface UsageAssetIndex {
  // A store's tables by name, trimmed and in lower case, in the list's order, by the store's id.
  byStoreAndName: Map<string, Map<string, Array<UsageAsset>>>;
  /*
   * Each table's place in the list, by its id - the first, for an id listed
   * twice: built when first asked for (getUsageAssetPositions).
   */
  positionById: Map<string, number> | null;
  // How long the list was.
  length: number;
}

const USAGE_ASSET_INDEXES: WeakMap<
  ReadonlyArray<UsageAsset>,
  UsageAssetIndex
> = new WeakMap();

export function getUsageAssetIndex(
  assets: ReadonlyArray<UsageAsset>,
): UsageAssetIndex {
  const known: UsageAssetIndex | undefined = USAGE_ASSET_INDEXES.get(assets);

  if (known && known.length === assets.length) {
    return known;
  }

  const index: UsageAssetIndex = {
    byStoreAndName: new Map(),
    positionById: null,
    length: assets.length,
  };

  for (const asset of assets) {
    let byName: Map<string, Array<UsageAsset>> | undefined =
      index.byStoreAndName.get(asset.dataStoreId);

    if (!byName) {
      byName = new Map();
      index.byStoreAndName.set(asset.dataStoreId, byName);
    }

    // A table with no name is never one a collection names.
    const name: string = normalizeName(asset.name || "");
    const named: Array<UsageAsset> | undefined = byName.get(name);

    if (named) {
      named.push(asset);
    } else {
      byName.set(name, [asset]);
    }
  }

  USAGE_ASSET_INDEXES.set(assets, index);

  return index;
}

// Each table's place in the list, by its id: what a producer that names tables by id is matched by.
export function getUsageAssetPositions(
  assets: ReadonlyArray<UsageAsset>,
): Map<string, number> {
  const index: UsageAssetIndex = getUsageAssetIndex(assets);

  if (!index.positionById) {
    const positionById: Map<string, number> = new Map();

    assets.forEach((asset: UsageAsset, position: number): void => {
      if (!positionById.has(asset.dataAssetId)) {
        positionById.set(asset.dataAssetId, position);
      }
    });

    index.positionById = positionById;
  }

  return index.positionById;
}

// The stores of one kind, as findUsageStore reads them.
interface UsageStoresOfKind {
  // In the list's order.
  stores: Array<UsageStore>;
  // By the name of the database each reads, trimmed and in lower case.
  byDatabase: Map<string, Array<UsageStore>>;
  // Those that name no database: a server-wide MongoDB, MySQL or ClickHouse store.
  namingNoDatabase: Array<UsageStore>;
}

interface UsageStoreIndex {
  byKind: Map<DataStoreKind, UsageStoresOfKind>;
  // How long the list was.
  length: number;
}

const USAGE_STORE_INDEXES: WeakMap<
  ReadonlyArray<UsageStore>,
  UsageStoreIndex
> = new WeakMap();

function getUsageStoreIndex(
  stores: ReadonlyArray<UsageStore>,
): UsageStoreIndex {
  const known: UsageStoreIndex | undefined = USAGE_STORE_INDEXES.get(stores);

  if (known && known.length === stores.length) {
    return known;
  }

  const index: UsageStoreIndex = { byKind: new Map(), length: stores.length };

  for (const store of stores) {
    let ofKind: UsageStoresOfKind | undefined = index.byKind.get(store.kind);

    if (!ofKind) {
      ofKind = { stores: [], byDatabase: new Map(), namingNoDatabase: [] };
      index.byKind.set(store.kind, ofKind);
    }

    ofKind.stores.push(store);

    if (store.databaseName === null) {
      ofKind.namingNoDatabase.push(store);
    } else if (typeof store.databaseName === "string") {
      const database: string = normalizeName(store.databaseName);
      const named: Array<UsageStore> | undefined =
        ofKind.byDatabase.get(database);

      if (named) {
        named.push(store);
      } else {
        ofKind.byDatabase.set(database, [store]);
      }
    }
  }

  USAGE_STORE_INDEXES.set(stores, index);

  return index;
}

/*
 * Indexes a catalog's lists as it is read (OpenLineageIngest.readCatalog),
 * once: its first match then costs no more than any other.
 */
export function indexUsageLists(data: {
  stores: ReadonlyArray<UsageStore>;
  assets: ReadonlyArray<UsageAsset>;
}): void {
  getUsageStoreIndex(data.stores);
  getUsageAssetIndex(data.assets);
}

export function getStoreKindOfDbSystem(value: unknown): DataStoreKind | null {
  if (typeof value !== "string" || !value.trim()) {
    return null;
  }

  const system: string = normalizeName(value);

  return (
    EXTRA_SYSTEM_KINDS[system] || DATABASE_ENGINE_STORE_KINDS[system] || null
  );
}

// The database a span's namespace names: "orders", or "instance|orders" for SQL Server.
export function readNamespaceDatabase(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }

  const parts: Array<string> = value.split("|");
  const database: string = normalizeName(parts[parts.length - 1] || "");

  return database && database.length <= MAX_IDENTIFIER_LENGTH ? database : null;
}

// Splits on dots outside quotes: "a"."b.c" is two parts.
function splitIdentifier(value: string): Array<string> {
  const parts: Array<string> = [];
  let current: string = "";
  let quote: string | null = null;

  for (const character of value) {
    if (quote) {
      if (character === quote) {
        quote = null;
      } else {
        current += character;
      }
      continue;
    }

    if (character === '"' || character === "`") {
      quote = character;
      continue;
    }

    if (character === "[") {
      quote = "]";
      continue;
    }

    if (character === ".") {
      parts.push(current);
      current = "";
      continue;
    }

    current += character;
  }

  parts.push(current);

  return parts;
}

/*
 * The table a collection names: "orders", "public.orders", "[dbo].[orders]",
 * or "orders_db.dbo.orders" (SQL Server's three parts, the database first).
 * Null for anything that is not a plain name - a subquery, a list, a
 * statement fragment.
 */
export function parseCollectionName(value: unknown): CollectionName | null {
  if (typeof value !== "string") {
    return null;
  }

  const trimmed: string = value.trim();

  if (!trimmed || NOT_A_NAME.test(trimmed.replace(QUOTED_PARTS, "x"))) {
    return null;
  }

  const parts: Array<string> = splitIdentifier(trimmed).map(normalizeName);

  if (
    parts.length === 0 ||
    parts.length > 3 ||
    parts.some((part: string) => {
      return !part || part.length > MAX_IDENTIFIER_LENGTH;
    })
  ) {
    return null;
  }

  return {
    schema: parts.length >= 2 ? parts[parts.length - 2]! : null,
    table: parts[parts.length - 1]!,
  };
}

function normalizeHost(value: string | null): string {
  return (value || "").trim().toLowerCase().replace(/:\d+$/, "");
}

// The one store a span's call went to, or null when that cannot be said for sure.
export function findUsageStore(data: {
  row: SpanTableUsageRow;
  stores: ReadonlyArray<UsageStore>;
}): UsageStore | null {
  const kind: DataStoreKind | null = getStoreKindOfDbSystem(data.row.dbSystem);

  if (!kind) {
    return null;
  }

  const ofKind: UsageStoresOfKind | undefined = getUsageStoreIndex(
    data.stores,
  ).byKind.get(kind);

  if (!ofKind) {
    return null;
  }

  const database: string | null = readNamespaceDatabase(data.row.dbNamespace);

  if (!database) {
    return ofKind.stores.length === 1 ? ofKind.stores[0]! : null;
  }

  const ofDatabase: Array<UsageStore> = ofKind.byDatabase.get(database) || [];
  // A MongoDB, MySQL or ClickHouse store that names no database reads every accessible one.
  const serverWide: Array<UsageStore> = SERVER_WIDE_STORE_KINDS.includes(kind)
    ? ofKind.namingNoDatabase
    : [];
  // Which one it is, when it is one, does not depend on their order.
  const named: Array<UsageStore> =
    serverWide.length === 0 ? ofDatabase : [...ofDatabase, ...serverWide];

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

// The table of a store a collection names, or null when it is not one, or could be several.
export function findUsageAsset(data: {
  store: UsageStore;
  collection: CollectionName;
  assets: ReadonlyArray<UsageAsset>;
}): UsageAsset | null {
  const sameName: ReadonlyArray<UsageAsset> =
    getUsageAssetIndex(data.assets)
      .byStoreAndName.get(data.store.dataStoreId)
      ?.get(data.collection.table) || [];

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

  // MySQL's schema is its database: the store's own.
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

/*
 * A MongoDB span's collection: one name, dots and all ("orders.archive" is
 * a collection), in the database its namespace names - the schema a
 * MongoDB store's tables are kept under.
 */
export function parseMongoCollectionName(
  row: SpanTableUsageRow,
): CollectionName | null {
  const table: string = normalizeName(row.collection || "");

  if (!table || table.length > MAX_IDENTIFIER_LENGTH) {
    return null;
  }

  return { schema: readNamespaceDatabase(row.dbNamespace), table };
}

// What one grouped span row says about which table a service read or wrote.
export function matchSpanTableUsage(data: {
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

  const store: UsageStore | null = findUsageStore({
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

  /*
   * MySQL's and ClickHouse's schema is the database: when a span names a
   * bare table under db.namespace, qualify it with that database so a
   * server-wide store matches only that database's table.
   */
  const collection: CollectionName =
    parsedCollection.schema === null &&
    (store.kind === DataStoreKind.MySql ||
      store.kind === DataStoreKind.ClickHouse)
      ? {
          schema: readNamespaceDatabase(data.row.dbNamespace),
          table: parsedCollection.table,
        }
      : parsedCollection;

  const asset: UsageAsset | null = findUsageAsset({
    store,
    collection,
    assets: data.assets,
  });

  return asset ? { asset, accessKind, operation } : null;
}
