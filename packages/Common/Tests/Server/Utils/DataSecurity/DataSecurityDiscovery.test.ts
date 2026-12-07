import DataSecurityDiscovery, {
  ACCESS_REVOKE_BATCH_SIZE,
  ACCESS_SEEN_REFRESH_IN_MS,
  ACCESS_STORES_PER_BATCH,
  AccessWrites,
  DiscoveredStore,
  getAccessColumns,
  getStoreChanges,
  INVENTORY_POSTURE_KINDS,
  MAX_ACCESS_ENTRIES_PER_STORE,
  mergeAccessEntries,
  planAccessWrites,
  postureFromInventory,
  STORE_SEEN_REFRESH_IN_MS,
} from "../../../../Server/Utils/DataSecurity/DataSecurityDiscovery";
import {
  CloudDataSecurityReadResult,
  CloudDataStoreRead,
} from "../../../../Server/Utils/DataSecurity/Cloud/DataSecurityCloudTypes";
import { DATA_SECURITY_EVALUATE_PROJECT_JOB } from "../../../../Server/Utils/DataSecurity/DataSecurityJobs";
import DataSecurityIssueAlerts from "../../../../Server/Utils/DataSecurity/DataSecurityIssueAlerts";
import DataSecurityIssueReconciler from "../../../../Server/Utils/DataSecurity/DataSecurityIssueReconciler";
import DeclaredDataStores from "../../../../Server/Utils/DataSecurity/DeclaredDataStores";
import Queue from "../../../../Server/Infrastructure/Queue";
import CloudAccountService from "../../../../Server/Services/CloudAccountService";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import DatabaseServerService from "../../../../Server/Services/DatabaseServerService";
import DataStoreAccessService from "../../../../Server/Services/DataStoreAccessService";
import DataStoreService from "../../../../Server/Services/DataStoreService";
import InventoryItemService from "../../../../Server/Services/InventoryItemService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import logger from "../../../../Server/Utils/Logger";
import CloudAccount from "../../../../Models/DatabaseModels/CloudAccount";
import DatabaseBaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import DatabaseServer from "../../../../Models/DatabaseModels/DatabaseServer";
import DataStore from "../../../../Models/DatabaseModels/DataStore";
import DataStoreAccess from "../../../../Models/DatabaseModels/DataStoreAccess";
import InventoryItem from "../../../../Models/DatabaseModels/InventoryItem";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { getTableColumns } from "../../../../Types/Database/TableColumn";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import EntityType from "../../../../Types/Telemetry/EntityType";
import {
  DataStoreAccessEntry,
  DataStoreAccessLevel,
  DataStorePrincipalType,
  getDataStoreAccessKey,
} from "../../../../Types/DataSecurity/DataStoreAccess";
import DataStoreEnvironment from "../../../../Types/DataSecurity/DataStoreEnvironment";
import {
  DATA_STORE_KINDS,
  DataStoreFamily,
  DataStoreKind,
  DataStoreKindInfo,
  DataStoreProvider,
} from "../../../../Types/DataSecurity/DataStoreKind";
import {
  cloudDataStoreKey,
  databaseServerDataStoreKey,
  telemetryDataStoreKey,
  tracedDatabaseDataStoreKey,
} from "../../../../Types/DataSecurity/DataStoreKey";
import { DataStorePostureFacts } from "../../../../Types/DataSecurity/DataStorePosture";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * Every store a project has, found without anyone adding one
 * (DataSecurityDiscovery): from cloud inventory, the Database product and
 * the service map, from the cloud data-security reads, and from telemetry.
 * Each source builds the same key for the same store, a store found again
 * is brought up to date rather than made twice, and a store whose source
 * is gone is archived. The DataStore and DataStoreAccess tables are
 * in-memory here; every source is a list of rows.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const NOW: Date = new Date("2026-10-27T12:00:00.000Z");
const INVENTORIED_AT: Date = new Date("2026-10-27T09:30:00.000Z");

let storeTable: Array<DataStore>;
let accessTable: Array<DataStoreAccess>;
let resources: Array<CloudResource>;
let accounts: Array<CloudAccount>;
let servers: Array<DatabaseServer>;
let nodes: Array<InventoryItem>;
let clock: Date;
let createSpy: jest.SpyInstance;
let updateSpy: jest.SpyInstance;
let resourcesSpy: jest.SpyInstance;
let nodesSpy: jest.SpyInstance;
let storesSpy: jest.SpyInstance;
let markSeenSpy: jest.SpyInstance;
let markReadSpy: jest.SpyInstance;
let accessFindSpy: jest.SpyInstance;
let accessCreateSpy: jest.SpyInstance;
let accessUpdateSpy: jest.SpyInstance;
let accessDeleteSpy: jest.SpyInstance;
let accessSeenSpy: jest.SpyInstance;
let queueSpy: jest.SpyInstance;
let errorSpy: jest.SpyInstance;
let archivedFeedSpy: jest.SpyInstance;
let archivedIssuesSpy: jest.SpyInstance;
let closedAlertsSpy: jest.SpyInstance;
let restoredFeedSpy: jest.SpyInstance;
let declareSpy: jest.SpyInstance;

function sameId(left: ObjectID | undefined | null, right: ObjectID): boolean {
  return Boolean(left) && left!.toString() === right.toString();
}

/*
 * A row of an in-memory table against what a query asks of it: a list
 * (Includes), the raw conditions QueryHelper builds - a list of ids
 * (anyOfIds), a list it is not in (notIn), a cursor (greaterThan) - and a
 * store's id. Other conditions are left to the tests that pin the query.
 */
function rawCondition(operator: FindOperator<unknown>): {
  sql: string;
  values: Array<string>;
} {
  const sql: string = operator.getSql ? operator.getSql("column") : "";
  const parameter: unknown = Object.values(
    operator.objectLiteralParameters || {},
  )[0];

  return {
    sql,
    values: (Array.isArray(parameter) ? parameter : [parameter]).map(
      (value: unknown): string => {
        return String(value);
      },
    ),
  };
}

// What a condition of a query asks of a value, worked out once a query.
function predicateOf(
  condition: unknown,
): (text: string | undefined) => boolean {
  if (condition instanceof ObjectID) {
    return (text: string | undefined): boolean => {
      return text === condition.toString();
    };
  }

  if (condition instanceof Includes) {
    const values: Set<string> = new Set(
      condition.values.map((item: unknown): string => {
        return String(item);
      }),
    );

    return (text: string | undefined): boolean => {
      return text !== undefined && values.has(text);
    };
  }

  if (condition instanceof FindOperator) {
    const { sql, values } = rawCondition(condition);
    const set: Set<string> = new Set(values);

    // An empty list: no row (anyOfIds), or every row (notIn).
    if (sql === "TRUE = FALSE" || sql === "TRUE = TRUE") {
      const isEveryRow: boolean = sql === "TRUE = TRUE";

      return (): boolean => {
        return isEveryRow;
      };
    }

    if (sql.includes("= ANY(")) {
      return (text: string | undefined): boolean => {
        return text !== undefined && set.has(text);
      };
    }

    if (sql.includes("NOT IN")) {
      return (text: string | undefined): boolean => {
        return text === undefined || !set.has(text);
      };
    }

    if (sql.includes(" > ")) {
      return (text: string | undefined): boolean => {
        return text !== undefined && text > values[0]!;
      };
    }

    throw new Error(`The test tables do not know the condition ${sql}.`);
  }

  return (): boolean => {
    return true;
  };
}

const CHECKED_COLUMNS: Array<string> = [
  "_id",
  "kind",
  "storeKey",
  "dataStoreId",
  "cloudResourceType",
];

function findIn<T extends DatabaseBaseModel>(
  table: Array<T>,
  findBy: {
    query: JSONObject;
    limit?: number | undefined;
    sort?: JSONObject | undefined;
  },
): Array<T> {
  const idOf: (row: T) => string = (row: T): string => {
    return row.id?.toString() || "";
  };
  // A page in id order, as a keyset read asks for it.
  const ordered: Array<T> = findBy.sort?.["_id"]
    ? [...table].sort((left: T, right: T): number => {
        return idOf(left) < idOf(right) ? -1 : idOf(left) > idOf(right) ? 1 : 0;
      })
    : table;
  const predicates: Array<{
    column: string;
    matches: (text: string | undefined) => boolean;
  }> = CHECKED_COLUMNS.filter((column: string): boolean => {
    return findBy.query[column] !== undefined;
  }).map((column: string) => {
    return { column, matches: predicateOf(findBy.query[column]) };
  });
  const rows: Array<T> = ordered.filter((row: T): boolean => {
    return predicates.every(
      (predicate: {
        column: string;
        matches: (text: string | undefined) => boolean;
      }): boolean => {
        const value: unknown =
          predicate.column === "_id"
            ? row.id
            : (row as unknown as Record<string, unknown>)[predicate.column];

        return predicate.matches(
          value === undefined || value === null ? undefined : String(value),
        );
      },
    );
  });

  return findBy.limit === undefined ? rows : rows.slice(0, findBy.limit);
}

// Ids, as text, in a set: what a bulk statement names.
function idSet(ids: Array<ObjectID>): Set<string> {
  return new Set(
    ids.map((id: ObjectID): string => {
      return id.toString();
    }),
  );
}

function idsOfCondition(condition: unknown): Array<string> {
  return condition instanceof FindOperator
    ? rawCondition(condition).values
    : [];
}

beforeEach(() => {
  storeTable = [];
  accessTable = [];
  resources = [];
  accounts = [];
  servers = [];
  nodes = [];
  clock = NOW;

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(clock.getTime());
  });

  resourcesSpy = jest
    .spyOn(CloudResourceService, "findBy")
    .mockImplementation((async (findBy: {
      query: JSONObject;
      limit?: number;
    }) => {
      return findIn(resources, findBy);
    }) as never);
  jest.spyOn(CloudAccountService, "findBy").mockImplementation((async () => {
    return accounts;
  }) as never);
  jest
    .spyOn(DatabaseServerService, "findBy")
    .mockImplementation((async (findBy: {
      query: JSONObject;
      limit?: number;
    }) => {
      return findIn(servers, findBy);
    }) as never);
  nodesSpy = jest
    .spyOn(InventoryItemService, "findBy")
    .mockImplementation((async (findBy: {
      query: JSONObject;
      limit?: number;
    }) => {
      return findIn(nodes, findBy);
    }) as never);

  storesSpy = jest
    .spyOn(DataStoreService, "findBy")
    .mockImplementation((async (findBy: {
      query: JSONObject;
      limit?: number;
    }) => {
      return findIn(storeTable, findBy);
    }) as never);
  // What the bulk statements do to the rows they name (DataStoreService).
  markSeenSpy = jest
    .spyOn(DataStoreService, "markSeen")
    .mockImplementation(
      async (data: {
        dataStoreIds: Array<ObjectID>;
        seenAt: Date;
        notSeenSince: Date;
      }): Promise<void> => {
        const ids: Set<string> = idSet(data.dataStoreIds);

        for (const store of storeTable) {
          if (
            ids.has(store.id?.toString() || "") &&
            (!store.lastSeenAt ||
              store.lastSeenAt.getTime() < data.notSeenSince.getTime())
          ) {
            store.lastSeenAt = data.seenAt;
          }
        }
      },
    );
  markReadSpy = jest
    .spyOn(DataStoreService, "markConfigurationRead")
    .mockImplementation(
      async (data: {
        dataStoreIds: Array<ObjectID>;
        readAt: Date;
        postureReadAt: string;
      }): Promise<void> => {
        const ids: Set<string> = idSet(data.dataStoreIds);

        for (const store of storeTable) {
          if (!ids.has(store.id?.toString() || "")) {
            continue;
          }

          store.configurationReadAt = data.readAt;

          if (
            !store.lastSeenAt ||
            store.lastSeenAt.getTime() < data.readAt.getTime()
          ) {
            store.lastSeenAt = data.readAt;
          }

          if (store.posture && typeof store.posture === "object") {
            store.posture = { ...store.posture, readAt: data.postureReadAt };
          }
        }
      },
    );
  jest.spyOn(DataStoreService, "findOneBy").mockImplementation((async (findBy: {
    query: JSONObject;
  }) => {
    return (
      storeTable.find((row: DataStore) => {
        return row.storeKey === findBy.query["storeKey"];
      }) || null
    );
  }) as never);
  createSpy = jest.spyOn(DataStoreService, "create").mockImplementation((async (
    createBy: CreateBy<DataStore>,
  ): Promise<DataStore> => {
    createBy.data.id = ObjectID.generate();
    storeTable.push(createBy.data);
    return createBy.data;
  }) as never);
  // The store's Timeline: what discovery says when a store leaves or comes back.
  archivedFeedSpy = jest
    .spyOn(DataStoreService, "writeArchivedFeed")
    .mockResolvedValue(undefined);
  restoredFeedSpy = jest
    .spyOn(DataStoreService, "writeRestoredFeed")
    .mockResolvedValue(undefined);
  /*
   * OneUptime's own security stores are declared on every pass (#10398):
   * their own suite holds how (DeclaredDataStores); here nothing is held.
   */
  declareSpy = jest
    .spyOn(DeclaredDataStores, "declareProject")
    .mockResolvedValue({});
  // An archived store's open issues, and their alerts, are resolved with it.
  archivedIssuesSpy = jest
    .spyOn(DataSecurityIssueReconciler, "resolveIssuesOfArchivedStore")
    .mockImplementation(async (data: { dataStoreId: ObjectID }) => {
      return [{ issueId: data.dataStoreId, why: "its store was archived" }];
    });
  closedAlertsSpy = jest
    .spyOn(DataSecurityIssueAlerts, "resolveForClosedIssues")
    .mockResolvedValue(0);
  updateSpy = jest
    .spyOn(DataStoreService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (data: { id: ObjectID; data: JSONObject }) => {
      const row: DataStore | undefined = storeTable.find((store: DataStore) => {
        return sameId(store.id, data.id);
      });

      for (const [column, value] of Object.entries(data.data)) {
        row?.setColumnValue(column, value);
      }
    }) as never);

  accessFindSpy = jest
    .spyOn(DataStoreAccessService, "findBy")
    .mockImplementation((async (findBy: {
      query: JSONObject;
      limit?: number;
    }) => {
      return findIn(accessTable, findBy);
    }) as never);
  accessCreateSpy = jest
    .spyOn(DataStoreAccessService, "createMany")
    .mockImplementation((async (createManyBy: {
      items: Array<DataStoreAccess>;
    }): Promise<Array<DataStoreAccess>> => {
      // The table's unique (dataStoreId, accessKey): one statement, all or none.
      const keys: Set<string> = new Set(
        accessTable.map((entry: DataStoreAccess): string => {
          return `${entry.dataStoreId?.toString()}|${entry.accessKey}`;
        }),
      );

      for (const item of createManyBy.items) {
        const key: string = `${item.dataStoreId?.toString()}|${item.accessKey}`;

        if (keys.has(key)) {
          throw new Error("duplicate key value violates unique constraint");
        }

        keys.add(key);
      }

      for (const item of createManyBy.items) {
        item.id = ObjectID.generate();
        accessTable.push(item);
      }

      return createManyBy.items;
    }) as never);
  accessSeenSpy = jest
    .spyOn(DataStoreAccessService, "markSeen")
    .mockImplementation(
      async (data: {
        dataStoreAccessIds: Array<ObjectID>;
        seenAt: Date;
        notSeenSince: Date;
      }): Promise<void> => {
        const ids: Set<string> = idSet(data.dataStoreAccessIds);

        for (const entry of accessTable) {
          if (
            ids.has(entry.id?.toString() || "") &&
            (!entry.lastSeenAt ||
              entry.lastSeenAt.getTime() < data.notSeenSince.getTime())
          ) {
            entry.lastSeenAt = data.seenAt;
          }
        }
      },
    );
  accessUpdateSpy = jest
    .spyOn(DataStoreAccessService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (data: { id: ObjectID; data: JSONObject }) => {
      const row: DataStoreAccess | undefined = accessTable.find(
        (entry: DataStoreAccess) => {
          return sameId(entry.id, data.id);
        },
      );

      for (const [column, value] of Object.entries(data.data)) {
        row?.setColumnValue(column, value);
      }
    }) as never);
  accessDeleteSpy = jest
    .spyOn(DataStoreAccessService, "deleteBy")
    .mockImplementation((async (deleteBy: { query: JSONObject }) => {
      const ids: Set<string> = new Set(idsOfCondition(deleteBy.query["_id"]));
      const before: number = accessTable.length;

      accessTable = accessTable.filter((entry: DataStoreAccess) => {
        return !ids.has(entry.id?.toString() || "");
      });

      return before - accessTable.length;
    }) as never);

  queueSpy = jest.spyOn(Queue, "addJob").mockResolvedValue(undefined as never);
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

function resourceOf(data: {
  name?: string | undefined;
  type: string;
  provider?: CloudProvider | undefined;
  providerResourceId?: string | undefined;
  resourceIdentifier?: string | undefined;
  accountId?: string | undefined;
  region?: string | undefined;
  tags?: Record<string, string> | undefined;
  properties?: JSONObject | undefined;
  inventoriedAt?: Date | undefined;
  connectionId?: ObjectID | undefined;
}): CloudResource {
  const resource: CloudResource = new CloudResource(ObjectID.generate());

  if (data.name !== undefined) {
    resource.name = data.name;
  }

  resource.cloudResourceType = data.type;
  resource.cloudProvider = data.provider || CloudProvider.AWS;

  if (data.providerResourceId !== undefined) {
    resource.providerResourceId = data.providerResourceId;
  }

  if (data.resourceIdentifier !== undefined) {
    resource.resourceIdentifier = data.resourceIdentifier;
  }

  resource.cloudAccountId = data.accountId || "123456789012";
  resource.cloudRegion = data.region || "us-east-1";

  if (data.tags) {
    resource.cloudTags = data.tags;
  }

  if (data.properties) {
    resource.cloudProperties = data.properties;
  }

  if (data.inventoriedAt) {
    resource.inventoriedAt = data.inventoriedAt;
  }

  if (data.connectionId) {
    resource.cloudConnectionId = data.connectionId;
  }

  return resource;
}

function bucket(name: string, tags?: Record<string, string>): CloudResource {
  return resourceOf({
    name,
    type: "AWS::S3::Bucket",
    providerResourceId: `arn:aws:s3:::${name}`,
    tags,
  });
}

function serverOf(data: {
  name?: string | undefined;
  dbSystem: string;
  serverAddress?: string | undefined;
}): DatabaseServer {
  const server: DatabaseServer = new DatabaseServer(ObjectID.generate());

  if (data.name !== undefined) {
    server.name = data.name;
  }

  server.dbSystem = data.dbSystem;

  if (data.serverAddress !== undefined) {
    server.serverAddress = data.serverAddress;
  }

  return server;
}

function nodeOf(attributes: JSONObject): InventoryItem {
  const node: InventoryItem = new InventoryItem();
  node.identifyingAttributes = attributes;
  return node;
}

function storeNamed(name: string): DataStore {
  const found: DataStore | undefined = storeTable.find((store: DataStore) => {
    return store.name === name;
  });

  if (!found) {
    throw new Error(`No store named ${name}.`);
  }

  return found;
}

function existingStore(data: {
  storeKey: string;
  name: string;
  discoveredFrom?: string | undefined;
  isArchived?: boolean | undefined;
  posture?: DataStorePostureFacts | undefined;
  environment?: DataStoreEnvironment | undefined;
}): DataStore {
  const store: DataStore = new DataStore(ObjectID.generate());
  store.projectId = PROJECT_ID;
  store.storeKey = data.storeKey;
  store.name = data.name;

  if (data.discoveredFrom !== undefined) {
    store.discoveredFrom = data.discoveredFrom;
  }

  store.isArchived = Boolean(data.isArchived);

  if (data.posture) {
    store.posture = data.posture;
  }

  if (data.environment) {
    store.environment = data.environment;
  }

  storeTable.push(store);
  return store;
}

function updatesOf(store: DataStore): Array<JSONObject> {
  return updateSpy.mock.calls
    .map((call: Array<unknown>): { id: ObjectID; data: JSONObject } => {
      return call[0] as { id: ObjectID; data: JSONObject };
    })
    .filter((write: { id: ObjectID }) => {
      return sameId(store.id, write.id);
    })
    .map((write: { data: JSONObject }): JSONObject => {
      return write.data;
    });
}

function updatesOfAccess(entry: DataStoreAccess): Array<JSONObject> {
  return accessUpdateSpy.mock.calls
    .map((call: Array<unknown>): { id: ObjectID; data: JSONObject } => {
      return call[0] as { id: ObjectID; data: JSONObject };
    })
    .filter((write: { id: ObjectID }) => {
      return sameId(entry.id, write.id);
    })
    .map((write: { data: JSONObject }): JSONObject => {
      return write.data;
    });
}

function discover(): Promise<number> {
  return DataSecurityDiscovery.discoverProject(PROJECT_ID);
}

const DATA_STORE_COLUMNS: Set<string> = new Set(
  Object.keys(getTableColumns(new DataStore())),
);

describe("postureFromInventory", () => {
  test("an RDS instance's encryption, exposure, deletion protection and backups, as inventory keeps them", () => {
    expect(
      postureFromInventory(
        DataStoreKind.AwsRdsInstance,
        {
          StorageEncrypted: true,
          PubliclyAccessible: "false",
          DeletionProtection: "true",
          BackupRetentionPeriod: 7,
        },
        INVENTORIED_AT,
      ),
    ).toEqual({
      readAt: INVENTORIED_AT.toISOString(),
      encryptedAtRest: true,
      publicNetworkAccess: false,
      deletionProtection: true,
      backupRetentionDays: 7,
      backupsEnabled: true,
    });
  });

  test("an Aurora cluster with no backup retention has its backups off; a value it cannot read is null", () => {
    expect(
      postureFromInventory(
        DataStoreKind.AwsRdsCluster,
        {
          StorageEncrypted: "yes",
          PubliclyAccessible: false,
          BackupRetentionPeriod: "0",
        },
        INVENTORIED_AT,
      ),
    ).toEqual({
      readAt: INVENTORIED_AT.toISOString(),
      encryptedAtRest: null,
      publicNetworkAccess: false,
      deletionProtection: undefined,
      backupRetentionDays: 0,
      backupsEnabled: false,
    });
  });

  test("a retention that is not a number says nothing about backups", () => {
    const posture: DataStorePostureFacts | null = postureFromInventory(
      DataStoreKind.AwsRdsInstance,
      { BackupRetentionPeriod: "seven" },
      INVENTORIED_AT,
    );

    expect(posture?.backupRetentionDays).toBeNull();
    expect(posture?.backupsEnabled).toBeNull();
  });

  test("a DynamoDB table is always encrypted, with its recovery and deletion protection read", () => {
    expect(
      postureFromInventory(
        DataStoreKind.AwsDynamoDbTable,
        {
          "PointInTimeRecoverySpecification.PointInTimeRecoveryEnabled":
            "false",
          DeletionProtectionEnabled: true,
        },
        INVENTORIED_AT,
      ),
    ).toEqual({
      readAt: INVENTORIED_AT.toISOString(),
      encryptedAtRest: true,
      pointInTimeRecovery: false,
      deletionProtection: true,
    });
  });

  test("other kinds, and inventory without properties or a time, say nothing", () => {
    expect(
      postureFromInventory(
        DataStoreKind.AwsS3Bucket,
        { Encrypted: true },
        INVENTORIED_AT,
      ),
    ).toBeNull();
    expect(
      postureFromInventory(
        DataStoreKind.AwsRdsInstance,
        undefined,
        INVENTORIED_AT,
      ),
    ).toBeNull();
    expect(
      postureFromInventory(
        DataStoreKind.AwsRdsInstance,
        { StorageEncrypted: true },
        undefined,
      ),
    ).toBeNull();
  });
});

describe("discoverProject: cloud inventory", () => {
  test("asks inventory for every cloud type that holds data, and nothing archived", async () => {
    await discover();

    const reads: Array<{
      query: JSONObject;
      select: JSONObject;
      props: JSONObject;
      sort: JSONObject;
    }> = resourcesSpy.mock.calls.map((call: Array<unknown>) => {
      return call[0] as {
        query: JSONObject;
        select: JSONObject;
        props: JSONObject;
        sort: JSONObject;
      };
    });
    const types: Array<string> = DATA_STORE_KINDS.map(
      (info: DataStoreKindInfo) => {
        return info.cloudResourceType;
      },
    ).filter((type: string | undefined): type is string => {
      return Boolean(type);
    });

    // Two reads: the kinds whose properties say a posture, then the rest.
    expect(reads).toHaveLength(2);

    for (const findBy of reads) {
      expect(findBy.query["projectId"]).toEqual(PROJECT_ID);
      expect(findBy.query["isArchived"]).toBe(false);
      expect(findBy.props).toEqual({ isRoot: true });
      // A page at a time, by id: never only the newest.
      expect(findBy.sort).toEqual({ _id: "ASC" });
    }

    const postureTypes: Array<string> = (
      reads[0]!.query["cloudResourceType"] as Includes
    ).values as Array<string>;
    const otherTypes: Array<string> = (
      reads[1]!.query["cloudResourceType"] as Includes
    ).values as Array<string>;

    expect([...postureTypes, ...otherTypes].sort()).toEqual([...types].sort());
    expect(postureTypes.sort()).toEqual(
      INVENTORY_POSTURE_KINDS.map((kind: DataStoreKind): string => {
        return DATA_STORE_KINDS.find((info: DataStoreKindInfo): boolean => {
          return info.kind === kind;
        })!.cloudResourceType!;
      }).sort(),
    );
    // Only those kinds' properties are loaded.
    expect(reads[0]!.select["cloudProperties"]).toBe(true);
    expect(reads[1]!.select["cloudProperties"]).toBeUndefined();
    expect(reads[1]!.select["cloudTags"]).toBe(true);
    expect(types).toEqual(
      expect.arrayContaining([
        "AWS::S3::Bucket",
        "AWS::RDS::DBInstance",
        "Microsoft.Storage/storageAccounts",
        "gcs_bucket",
        "bigquery_dataset",
      ]),
    );
  });

  test("only the kinds read for their properties have a posture in inventory", () => {
    const properties: JSONObject = {
      StorageEncrypted: true,
      PubliclyAccessible: false,
      DeletionProtectionEnabled: true,
      Encrypted: true,
    };

    for (const info of DATA_STORE_KINDS) {
      expect({
        kind: info.kind,
        hasPosture:
          postureFromInventory(info.kind, properties, INVENTORIED_AT) !== null,
      }).toEqual({
        kind: info.kind,
        hasPosture: INVENTORY_POSTURE_KINDS.includes(info.kind),
      });
    }
  });

  test("every data-store resource is found, however many: a page at a time, past the first", async () => {
    // More resources than one page holds, in id order as Postgres pages them.
    resources = Array.from({ length: 10050 }, (_: unknown, index: number) => {
      const resource: CloudResource = bucket(`bucket-${index}`);
      resource.id = new ObjectID(
        `00000000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
      );
      return resource;
    });
    createSpy.mockImplementation((async (
      createBy: CreateBy<DataStore>,
    ): Promise<DataStore> => {
      createBy.data.id = ObjectID.generate();
      storeTable.push(createBy.data);
      return createBy.data;
    }) as never);

    const created: number = await discover();

    // At most MAX_DISCOVERED made a run; the rest the next.
    expect(created).toBe(10000);
    expect(await discover()).toBe(50);
    expect(storeTable).toHaveLength(10050);
    // Nothing found is taken for gone.
    expect(archivedFeedSpy).not.toHaveBeenCalled();
  });

  test("a bucket in inventory becomes a store: its key, kind, provider, family and where it lives", async () => {
    const account: CloudAccount = new CloudAccount(ObjectID.generate());
    account.provider = CloudProvider.AWS;
    account.accountId = "123456789012";
    accounts = [account];
    resources = [
      resourceOf({
        name: "customer-exports",
        type: "AWS::S3::Bucket",
        providerResourceId: "arn:aws:s3:::customer-exports",
        accountId: "123456789012",
        region: "eu-west-1",
        tags: { team: "growth" },
        connectionId: CONNECTION_ID,
      }),
    ];

    const created: number = await discover();

    expect(created).toBe(1);
    expect(createSpy).toHaveBeenCalledTimes(1);

    const store: DataStore = storeNamed("customer-exports");

    expect(store.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(store.storeKey).toBe(
      "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
    );
    expect(store.storeKey).toBe(
      cloudDataStoreKey({
        provider: "aws",
        kind: DataStoreKind.AwsS3Bucket,
        providerResourceId: "arn:aws:s3:::customer-exports",
      }),
    );
    expect(store.kind).toBe(DataStoreKind.AwsS3Bucket);
    expect(store.provider).toBe(DataStoreProvider.Aws);
    expect(store.family).toBe(DataStoreFamily.ObjectStorage);
    expect(store.discoveredFrom).toBe("Cloud inventory");
    expect(store.cloudResourceId?.toString()).toBe(
      resources[0]!.id!.toString(),
    );
    expect(store.providerResourceId).toBe("arn:aws:s3:::customer-exports");
    expect(store.cloudAccountNumber).toBe("123456789012");
    expect(store.cloudAccountId?.toString()).toBe(account.id!.toString());
    expect(store.cloudConnectionId?.toString()).toBe(CONNECTION_ID.toString());
    expect(store.region).toBe("eu-west-1");
    expect(store.cloudTags).toEqual({ team: "growth" });
    expect(store.environment).toBe(DataStoreEnvironment.Unknown);
    expect(store.posture).toBeUndefined();
    expect(store.firstSeenAt).toEqual(NOW);
    expect(store.lastSeenAt).toEqual(NOW);
    expect(store.nextContentScanAt).toEqual(NOW);
    expect((createSpy.mock.calls[0]![0] as CreateBy<DataStore>).props).toEqual({
      isRoot: true,
    });
  });

  test("an RDS instance arrives with the posture inventory already knows", async () => {
    resources = [
      resourceOf({
        name: "orders-db",
        type: "AWS::RDS::DBInstance",
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:orders-db",
        properties: { StorageEncrypted: false, PubliclyAccessible: true },
        inventoriedAt: INVENTORIED_AT,
      }),
      resourceOf({
        name: "billing-db",
        type: "AWS::RDS::DBInstance",
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:billing-db",
        properties: { StorageEncrypted: true },
      }),
    ];

    await discover();

    expect(storeNamed("orders-db").posture).toMatchObject({
      readAt: INVENTORIED_AT.toISOString(),
      encryptedAtRest: false,
      publicNetworkAccess: true,
    });
    expect(storeNamed("orders-db").family).toBe(DataStoreFamily.Database);
    // Inventoried at an unknown time: as of this sweep.
    expect(storeNamed("billing-db").posture?.readAt).toBe(NOW.toISOString());
  });

  test("the environment is read from the tags first, then from the name", async () => {
    resources = [
      bucket("orders-staging"),
      bucket("payments-archive", { Environment: "production" }),
      bucket("orders-dev-copy", { env: "prod" }),
      bucket("shared-assets"),
    ];

    await discover();

    expect(storeNamed("orders-staging").environment).toBe(
      DataStoreEnvironment.Staging,
    );
    expect(storeNamed("payments-archive").environment).toBe(
      DataStoreEnvironment.Production,
    );
    expect(storeNamed("orders-dev-copy").environment).toBe(
      DataStoreEnvironment.Production,
    );
    expect(storeNamed("shared-assets").environment).toBe(
      DataStoreEnvironment.Unknown,
    );
  });

  test("an Azure resource id is keyed without case; a nameless resource is named by its id", async () => {
    resources = [
      resourceOf({
        type: "Microsoft.Storage/storageAccounts",
        provider: CloudProvider.Azure,
        providerResourceId:
          "/subscriptions/SUB-1/resourceGroups/Data/providers/Microsoft.Storage/storageAccounts/CustomerFiles",
      }),
    ];

    await discover();

    const store: DataStore = storeTable[0]!;

    expect(store.storeKey).toBe(
      "cloud:azure:Azure Storage Account:/subscriptions/sub-1/resourcegroups/data/providers/microsoft.storage/storageaccounts/customerfiles",
    );
    expect(store.name).toBe(
      "/subscriptions/SUB-1/resourceGroups/Data/providers/Microsoft.Storage/storageAccounts/CustomerFiles",
    );
    expect(store.provider).toBe(DataStoreProvider.Azure);
  });

  test("a resource with no provider id falls back to its identifier; one with neither, no provider or an unknown type is skipped", async () => {
    const noProvider: CloudResource = bucket("no-provider");
    delete noProvider.cloudProvider;

    resources = [
      resourceOf({
        name: "by-identifier",
        type: "AWS::S3::Bucket",
        resourceIdentifier: "by-identifier",
      }),
      resourceOf({ name: "no-id-at-all", type: "AWS::S3::Bucket" }),
      noProvider,
      resourceOf({
        name: "a-queue",
        type: "AWS::SQS::Queue",
        providerResourceId: "arn:aws:sqs:us-east-1:123456789012:a-queue",
      }),
    ];

    const created: number = await discover();

    expect(created).toBe(1);
    expect(
      storeTable.map((store: DataStore) => {
        return store.name;
      }),
    ).toEqual(["by-identifier"]);
    expect(storeTable[0]!.providerResourceId).toBe("by-identifier");
  });

  test("long cloud values are cut to their columns", async () => {
    resources = [
      resourceOf({
        name: "n".repeat(600),
        type: "AWS::S3::Bucket",
        providerResourceId: `arn:aws:s3:::${"p".repeat(600)}`,
        accountId: "a".repeat(150),
        region: "r".repeat(150),
      }),
    ];

    await discover();

    const store: DataStore = storeTable[0]!;

    expect(store.name).toHaveLength(500);
    expect(store.providerResourceId).toHaveLength(500);
    expect(store.cloudAccountNumber).toHaveLength(100);
    expect(store.region).toHaveLength(100);
    expect(store.storeKey!.length).toBeLessThanOrEqual(500);
  });
});

describe("discoverProject: the Database product", () => {
  test("every monitored database server becomes a store, keyed by its row", async () => {
    servers = [
      serverOf({
        name: "billing-prod",
        dbSystem: "PostgreSQL",
        serverAddress: "10.0.0.5",
      }),
      serverOf({ dbSystem: "mariadb", serverAddress: "mysql.internal" }),
      serverOf({ dbSystem: "redis" }),
      serverOf({ name: "old-cluster", dbSystem: "cassandra" }),
    ];

    const created: number = await discover();

    expect(created).toBe(3);

    const billing: DataStore = storeNamed("billing-prod");

    expect(billing.storeKey).toBe(
      databaseServerDataStoreKey(servers[0]!.id!.toString()),
    );
    expect(billing.storeKey).toBe(`database:${servers[0]!.id!.toString()}`);
    expect(billing.kind).toBe(DataStoreKind.PostgreSql);
    expect(billing.provider).toBe(DataStoreProvider.SelfManaged);
    expect(billing.family).toBe(DataStoreFamily.Database);
    expect(billing.discoveredFrom).toBe("Database product");
    expect(billing.databaseServerId?.toString()).toBe(
      servers[0]!.id!.toString(),
    );
    expect(billing.environment).toBe(DataStoreEnvironment.Production);
    expect(storeNamed("mysql.internal").kind).toBe(DataStoreKind.MySql);
    expect(storeNamed(DataStoreKind.Redis).kind).toBe(DataStoreKind.Redis);
  });
});

describe("discoverProject: the service map", () => {
  test("a database services talk to that no source lists becomes a store of its own", async () => {
    nodes = [
      nodeOf({
        "db.system.name": "postgresql",
        "server.address": "db.internal",
        "db.namespace": "orders",
      }),
    ];

    const created: number = await discover();

    expect(created).toBe(1);

    const store: DataStore = storeNamed("orders on db.internal");

    expect(store.storeKey).toBe(
      tracedDatabaseDataStoreKey({
        system: "postgresql",
        address: "db.internal",
        namespace: "orders",
      }),
    );
    expect(store.storeKey).toBe("traced:postgresql:db.internal:orders");
    expect(store.kind).toBe(DataStoreKind.PostgreSql);
    expect(store.discoveredFrom).toBe("Service map");
    expect((nodesSpy.mock.calls[0]![0] as { query: JSONObject }).query).toEqual(
      {
        projectId: PROJECT_ID,
        entityType: EntityType.Database,
        isArchived: false,
      },
    );
  });

  test("a database without a name is named by its address; an engine nobody knows, or no address, is skipped", async () => {
    nodes = [
      nodeOf({ "db.system.name": "redis", "server.address": "cache.internal" }),
      nodeOf({
        "db.system.name": "couchbase",
        "server.address": "cb.internal",
      }),
      nodeOf({ "db.system.name": "mysql" }),
    ];

    await discover();

    expect(
      storeTable.map((store: DataStore) => {
        return store.name;
      }),
    ).toEqual(["cache.internal"]);
    expect(storeTable[0]!.storeKey).toBe("traced:redis:cache.internal:");
  });

  test("a database the map names twice is one store", async () => {
    nodes = [
      nodeOf({
        "db.system.name": "postgresql",
        "server.address": "DB.internal",
      }),
      nodeOf({
        "db.system.name": "PostgreSQL",
        "server.address": "db.internal",
      }),
    ];

    const created: number = await discover();

    expect(created).toBe(1);
    expect(storeTable).toHaveLength(1);
  });

  test("an address another source already names is that source's store", async () => {
    const server: DatabaseServer = serverOf({
      name: "PG.acme.internal",
      dbSystem: "postgresql",
    });
    const monitored: DataStore = existingStore({
      storeKey: databaseServerDataStoreKey(server.id!.toString()),
      name: "PG.acme.internal",
      discoveredFrom: "Database product",
    });
    servers = [server];
    nodes = [
      nodeOf({
        "db.system.name": "postgresql",
        "server.address": "pg.acme.internal",
        "db.namespace": "orders",
      }),
    ];

    const created: number = await discover();

    expect(created).toBe(0);
    expect(createSpy).not.toHaveBeenCalled();
    expect(storeTable).toEqual([monitored]);
    expect(monitored.isArchived).toBe(false);
  });

  test("a database the service map keeps seeing stays a store, sweep after sweep", async () => {
    nodes = [
      nodeOf({
        "db.system.name": "mongodb",
        "server.address": "mongo.internal",
      }),
      nodeOf({
        "db.system.name": "postgresql",
        "server.address": "db.internal",
        "db.namespace": "orders",
      }),
    ];

    expect(await discover()).toBe(2);

    clock = new Date(NOW.getTime() + 15 * 60 * 1000);

    expect(await discover()).toBe(0);
    clock = new Date(NOW.getTime() + 30 * 60 * 1000);
    expect(await discover()).toBe(0);

    expect(storeTable).toHaveLength(2);
    // Found exactly as they are: nothing written, within the hour.
    expect(updateSpy).not.toHaveBeenCalled();

    for (const store of storeTable) {
      expect({ name: store.name, isArchived: store.isArchived }).toEqual({
        name: store.name,
        isArchived: undefined,
      });
      expect(store.lastSeenAt).toEqual(NOW);
    }

    // An hour on, they are marked seen, both in one statement.
    markSeenSpy.mockClear();
    clock = new Date(NOW.getTime() + STORE_SEEN_REFRESH_IN_MS + 1000);
    expect(await discover()).toBe(0);

    expect(updateSpy).not.toHaveBeenCalled();
    expect(markSeenSpy).toHaveBeenCalledTimes(1);
    expect(
      (markSeenSpy.mock.calls[0]![0] as { dataStoreIds: Array<ObjectID> })
        .dataStoreIds,
    ).toHaveLength(2);

    for (const store of storeTable) {
      expect(store.lastSeenAt).toEqual(clock);
    }
  });
});

describe("discoverProject: the stores OneUptime declares", () => {
  test("are declared on every pass, at the pass's time, and queue no evaluation of their own", async () => {
    await discover();

    expect(declareSpy).toHaveBeenCalledTimes(1);
    expect(declareSpy.mock.calls[0]![0]).toEqual(PROJECT_ID);
    expect(declareSpy.mock.calls[0]![1]).toEqual({ now: NOW });
    expect(queueSpy).not.toHaveBeenCalled();
  });

  test("a declared store is never archived as gone from a sweep", async () => {
    const declared: DataStore = existingStore({
      storeKey: "oneuptime:security-events",
      name: "Security Events",
      discoveredFrom: "OneUptime",
    });

    await discover();

    expect(updatesOf(declared)).toEqual([]);
    expect(archivedFeedSpy).not.toHaveBeenCalled();
  });
});

describe("discoverProject: stores found before", () => {
  test("a store found again is brought up to date, not made again, and nothing is queued", async () => {
    const store: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
      name: "customer-exports",
      discoveredFrom: "Cloud inventory",
    });
    resources = [bucket("customer-exports", { team: "growth" })];

    const created: number = await discover();

    expect(created).toBe(0);
    expect(createSpy).not.toHaveBeenCalled();
    expect(updatesOf(store)).toHaveLength(1);
    // What changed, and when it was seen: the name it had already is not written.
    expect(updatesOf(store)[0]).toMatchObject({
      providerResourceId: "arn:aws:s3:::customer-exports",
      cloudTags: { team: "growth" },
      lastSeenAt: NOW,
    });
    expect(updatesOf(store)[0]).not.toHaveProperty("name");
    expect(updatesOf(store)[0]).not.toHaveProperty("isArchived");
    expect(queueSpy).not.toHaveBeenCalled();
  });

  test("a store found again exactly as its row says is not written at all (#12346)", async () => {
    resources = [
      bucket("customer-exports", { team: "growth" }),
      resourceOf({
        name: "orders-db",
        type: "AWS::RDS::DBInstance",
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:orders-db",
        properties: { StorageEncrypted: true, PubliclyAccessible: false },
        inventoriedAt: INVENTORIED_AT,
        connectionId: CONNECTION_ID,
      }),
    ];
    servers = [serverOf({ name: "billing-prod", dbSystem: "postgresql" })];
    nodes = [
      nodeOf({ "db.system.name": "redis", "server.address": "cache.internal" }),
    ];

    expect(await discover()).toBe(4);

    createSpy.mockClear();
    queueSpy.mockClear();
    markSeenSpy.mockClear();

    // The next sweeps, inventory read again since: the same facts.
    for (const minutes of [15, 30, 45]) {
      clock = new Date(NOW.getTime() + minutes * 60 * 1000);
      resources[1]!.inventoriedAt = clock;

      expect(await discover()).toBe(0);
    }

    expect(createSpy).not.toHaveBeenCalled();
    expect(updateSpy).not.toHaveBeenCalled();
    expect(queueSpy).not.toHaveBeenCalled();

    // Each sweep's bulk statement names no store: all were seen this hour.
    for (const call of markSeenSpy.mock.calls) {
      expect(
        (call[0] as { dataStoreIds: Array<ObjectID> }).dataStoreIds,
      ).toEqual([]);
    }

    // The posture's facts are the same: its first reading stays.
    expect(storeNamed("orders-db").posture?.readAt).toBe(
      INVENTORIED_AT.toISOString(),
    );
  });

  test("a change to a resource's tags or posture is written at the next sweep, and only that", async () => {
    resources = [
      bucket("customer-exports", { team: "growth" }),
      resourceOf({
        name: "orders-db",
        type: "AWS::RDS::DBInstance",
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:orders-db",
        properties: { StorageEncrypted: true, PubliclyAccessible: false },
        inventoriedAt: INVENTORIED_AT,
      }),
    ];

    await discover();
    queueSpy.mockClear();

    clock = new Date(NOW.getTime() + 15 * 60 * 1000);
    resources[0]!.cloudTags = { team: "growth", owner: "data" };
    resources[1]!.cloudProperties = {
      StorageEncrypted: true,
      PubliclyAccessible: true,
    };
    resources[1]!.inventoriedAt = clock;

    await discover();

    const bucketStore: DataStore = storeNamed("customer-exports");
    const database: DataStore = storeNamed("orders-db");

    expect(updatesOf(bucketStore)).toEqual([
      { cloudTags: { team: "growth", owner: "data" }, lastSeenAt: clock },
    ]);
    expect(updatesOf(database)).toHaveLength(1);
    expect(Object.keys(updatesOf(database)[0]!).sort()).toEqual([
      "lastSeenAt",
      "posture",
    ]);
    expect(database.posture).toMatchObject({
      readAt: clock.toISOString(),
      publicNetworkAccess: true,
    });
    // A posture that moved: the project's checks run again.
    expect(queueSpy).toHaveBeenCalledTimes(1);
    expect(queueSpy.mock.calls[0]![2]).toBe(DATA_SECURITY_EVALUATE_PROJECT_JOB);
  });

  test("a store found again an hour on is marked seen in bulk, never one statement a store", async () => {
    const stores: Array<DataStore> = ["first", "second", "third"].map(
      (name: string): DataStore => {
        resources.push(bucket(name));
        return existingStore({
          storeKey: `cloud:aws:AWS S3 Bucket:arn:aws:s3:::${name}`,
          name,
          discoveredFrom: "Cloud inventory",
        });
      },
    );

    // Brought up to date once: its row says what inventory says.
    await discover();
    updateSpy.mockClear();
    markSeenSpy.mockClear();

    clock = new Date(NOW.getTime() + 61 * 60 * 1000);

    await discover();

    expect(updateSpy).not.toHaveBeenCalled();
    expect(markSeenSpy).toHaveBeenCalledTimes(1);

    const marked: {
      projectId: ObjectID;
      dataStoreIds: Array<ObjectID>;
      seenAt: Date;
      notSeenSince: Date;
    } = markSeenSpy.mock.calls[0]![0] as {
      projectId: ObjectID;
      dataStoreIds: Array<ObjectID>;
      seenAt: Date;
      notSeenSince: Date;
    };

    expect(marked.projectId).toEqual(PROJECT_ID);
    expect(
      marked.dataStoreIds
        .map((id: ObjectID): string => {
          return id.toString();
        })
        .sort(),
    ).toEqual(
      stores
        .map((store: DataStore): string => {
          return store.id!.toString();
        })
        .sort(),
    );
    expect(marked.seenAt).toEqual(clock);
    expect(marked.notSeenSince).toEqual(
      new Date(clock.getTime() - STORE_SEEN_REFRESH_IN_MS),
    );

    for (const store of stores) {
      expect(store.lastSeenAt).toEqual(clock);
    }
  });

  test("the stores matched are read a page at a time, and never a service's telemetry or a declared store", async () => {
    await discover();

    const findBy: { query: JSONObject; sort: JSONObject; limit: number } =
      storesSpy.mock.calls[0]![0] as {
        query: JSONObject;
        sort: JSONObject;
        limit: number;
      };

    expect(findBy.query["projectId"]).toEqual(PROJECT_ID);
    expect(findBy.sort).toEqual({ _id: "ASC" });

    const kinds: FindOperator<unknown> = findBy.query[
      "kind"
    ] as unknown as FindOperator<unknown>;

    expect(rawCondition(kinds).sql).toContain("NOT IN");
    expect(rawCondition(kinds).values.sort()).toEqual(
      [
        DataStoreKind.TelemetryLogs,
        DataStoreKind.TelemetryTraces,
        DataStoreKind.TelemetryExceptions,
        DataStoreKind.TelemetrySessionReplays,
        DataStoreKind.TelemetryAiConversations,
        DataStoreKind.TelemetryMetrics,
        DataStoreKind.SecurityEvents,
        DataStoreKind.NetworkFlows,
        DataStoreKind.SecurityAddressVault,
        DataStoreKind.SecurityUserVault,
      ].sort(),
    );
  });

  test("a project with more than 10,000 telemetry stores still matches every store it found before (#12346)", async () => {
    /*
     * Telemetry's rows fill the first 10,000 the table gives: a read of that
     * many once missed the bucket's row, made it again - a unique violation
     * in Postgres - and never archived a store gone from the cloud.
     */
    for (let index: number = 0; index < 10050; index++) {
      const telemetry: DataStore = existingStore({
        storeKey: `telemetry:service-${index}:Logs`,
        name: `service-${index} · Logs`,
        discoveredFrom: "Telemetry",
      });
      telemetry.kind = DataStoreKind.TelemetryLogs;
    }

    const kept: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
      name: "customer-exports",
      discoveredFrom: "Cloud inventory",
    });
    kept.kind = DataStoreKind.AwsS3Bucket;
    const gone: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::deleted-exports",
      name: "deleted-exports",
      discoveredFrom: "Cloud inventory",
    });
    gone.kind = DataStoreKind.AwsS3Bucket;

    resources = [bucket("customer-exports")];

    expect(await discover()).toBe(0);

    expect(createSpy).not.toHaveBeenCalled();
    expect(errorSpy).not.toHaveBeenCalled();
    expect(updatesOf(kept)).toHaveLength(1);
    expect(kept.isArchived).toBe(false);
    expect(gone.isArchived).toBe(true);
    // Telemetry's own stores are no sweep's to archive.
    expect(archivedFeedSpy).toHaveBeenCalledTimes(1);
  });

  test("a store whose posture a read or a scan wrote keeps it; one inventory wrote follows inventory", async () => {
    const rdsKey: (name: string) => string = (name: string): string => {
      return cloudDataStoreKey({
        provider: "aws",
        kind: DataStoreKind.AwsRdsInstance,
        providerResourceId: `arn:aws:rds:us-east-1:123456789012:db:${name}`,
      });
    };
    // Scanned by a probe: its posture is the scan's, read when its configuration was.
    const scanned: DataStore = existingStore({
      storeKey: rdsKey("scanned-db"),
      name: "scanned-db",
      discoveredFrom: "Cloud inventory",
      posture: { readAt: "2026-10-26T00:00:00.000Z", encryptedAtRest: true },
    });
    scanned.configurationReadAt = new Date("2026-10-26T00:00:00.000Z");
    // Inventory's own posture, from before the database was made public.
    const inventoried: DataStore = existingStore({
      storeKey: rdsKey("inventoried-db"),
      name: "inventoried-db",
      discoveredFrom: "Cloud inventory",
      posture: {
        readAt: "2026-10-26T00:00:00.000Z",
        encryptedAtRest: true,
        publicNetworkAccess: false,
        deletionProtection: undefined,
        backupRetentionDays: null,
        backupsEnabled: null,
      },
    });

    resources = ["scanned-db", "inventoried-db"].map(
      (name: string): CloudResource => {
        return resourceOf({
          name,
          type: "AWS::RDS::DBInstance",
          providerResourceId: `arn:aws:rds:us-east-1:123456789012:db:${name}`,
          properties: { StorageEncrypted: true, PubliclyAccessible: true },
          inventoriedAt: INVENTORIED_AT,
        });
      },
    );

    await discover();

    expect(updatesOf(scanned)[0]).not.toHaveProperty("posture");
    expect(scanned.posture).toEqual({
      readAt: "2026-10-26T00:00:00.000Z",
      encryptedAtRest: true,
    });
    expect(updatesOf(inventoried)[0]!["posture"]).toEqual({
      readAt: INVENTORIED_AT.toISOString(),
      encryptedAtRest: true,
      publicNetworkAccess: true,
      backupRetentionDays: null,
      backupsEnabled: null,
    });
  });

  test("a sweep whose bulk mark fails is logged, and still archives what is gone", async () => {
    resources = [bucket("kept")];
    existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::kept",
      name: "kept",
      discoveredFrom: "Cloud inventory",
    });
    const gone: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::gone",
      name: "gone",
      discoveredFrom: "Cloud inventory",
    });
    markSeenSpy.mockRejectedValue(new Error("Postgres went away"));

    await discover();

    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not mark the stores of project ${PROJECT_ID.toString()} seen:`,
    );
    expect(gone.isArchived).toBe(true);
    expect(declareSpy).toHaveBeenCalledTimes(1);
  });

  test("a new store queues the project's evaluation", async () => {
    resources = [bucket("customer-exports")];

    await discover();

    expect(queueSpy).toHaveBeenCalledTimes(1);
    expect(queueSpy.mock.calls[0]![2]).toBe(DATA_SECURITY_EVALUATE_PROJECT_JOB);
    expect(queueSpy.mock.calls[0]![3]).toEqual({
      projectId: PROJECT_ID.toString(),
    });
  });

  test("inventory's posture never overwrites one a data-security read wrote, and fills one nobody has", async () => {
    const read: DataStore = existingStore({
      storeKey: cloudDataStoreKey({
        provider: "aws",
        kind: DataStoreKind.AwsRdsInstance,
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:orders-db",
      }),
      name: "orders-db",
      discoveredFrom: "Cloud read",
      posture: { readAt: "2026-10-26T00:00:00.000Z", encryptedAtRest: true },
    });
    const unread: DataStore = existingStore({
      storeKey: cloudDataStoreKey({
        provider: "aws",
        kind: DataStoreKind.AwsRdsInstance,
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:billing-db",
      }),
      name: "billing-db",
      discoveredFrom: "Cloud inventory",
    });
    resources = [
      resourceOf({
        name: "orders-db",
        type: "AWS::RDS::DBInstance",
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:orders-db",
        properties: { StorageEncrypted: false },
        inventoriedAt: INVENTORIED_AT,
      }),
      resourceOf({
        name: "billing-db",
        type: "AWS::RDS::DBInstance",
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:billing-db",
        properties: { StorageEncrypted: false },
        inventoriedAt: INVENTORIED_AT,
      }),
    ];

    await discover();

    expect(updatesOf(read)[0]).not.toHaveProperty("posture");
    expect(read.posture).toEqual({
      readAt: "2026-10-26T00:00:00.000Z",
      encryptedAtRest: true,
    });
    expect(updatesOf(unread)[0]!["posture"]).toMatchObject({
      encryptedAtRest: false,
    });
    expect(updatesOf(unread)[0]).not.toHaveProperty("postureIsFull");
  });

  test("an archived store found again comes back", async () => {
    const store: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
      name: "customer-exports",
      discoveredFrom: "Cloud inventory",
      isArchived: true,
    });
    resources = [bucket("customer-exports")];

    await discover();

    expect(updatesOf(store)[0]!["isArchived"]).toBe(false);
    expect(store.isArchived).toBe(false);
    // Its Timeline says it is back, once.
    expect(restoredFeedSpy).toHaveBeenCalledTimes(1);
    expect(restoredFeedSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      dataStoreId: store.id,
    });
    expect(archivedFeedSpy).not.toHaveBeenCalled();
    // Its checks run again, so an issue whose check still fails opens again.
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });

  test("an archived store found again exactly as its row says still comes back", async () => {
    resources = [bucket("customer-exports")];
    await discover();

    const store: DataStore = storeNamed("customer-exports");
    store.isArchived = true;
    updateSpy.mockClear();
    restoredFeedSpy.mockClear();

    await discover();

    expect(updatesOf(store)).toEqual([{ isArchived: false, lastSeenAt: NOW }]);
    expect(store.isArchived).toBe(false);
    expect(restoredFeedSpy).toHaveBeenCalledTimes(1);
  });

  test("a store found again that was never archived writes nothing to its Timeline", async () => {
    existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
      name: "customer-exports",
      discoveredFrom: "Cloud inventory",
    });
    resources = [bucket("customer-exports")];

    await discover();

    expect(restoredFeedSpy).not.toHaveBeenCalled();
    expect(archivedFeedSpy).not.toHaveBeenCalled();
  });

  test("an environment a person set is never overwritten; one nobody knows is filled in", async () => {
    const chosen: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::shared-assets",
      name: "shared-assets",
      discoveredFrom: "Cloud inventory",
      environment: DataStoreEnvironment.Production,
    });
    const unknown: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::legacy-exports",
      name: "legacy-exports",
      discoveredFrom: "Cloud inventory",
      environment: DataStoreEnvironment.Unknown,
    });
    resources = [
      bucket("shared-assets", { env: "dev" }),
      bucket("legacy-exports", { stage: "staging" }),
    ];

    await discover();

    expect(chosen.environment).toBe(DataStoreEnvironment.Production);
    expect(updatesOf(chosen)[0]).not.toHaveProperty("environment");
    expect(unknown.environment).toBe(DataStoreEnvironment.Staging);
  });

  test("stores whose sweep source is gone are archived, never deleted; stores from elsewhere stay", async () => {
    const goneBucket: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::deleted-bucket",
      name: "deleted-bucket",
      discoveredFrom: "Cloud inventory",
    });
    const goneServer: DataStore = existingStore({
      storeKey: "database:removed-server",
      name: "removed-server",
      discoveredFrom: "Database product",
    });
    const goneTraced: DataStore = existingStore({
      storeKey: "traced:mysql:old.internal:",
      name: "old.internal",
      discoveredFrom: "Service map",
    });
    const alreadyArchived: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::long-gone",
      name: "long-gone",
      discoveredFrom: "Cloud inventory",
      isArchived: true,
    });
    const cloudRead: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::read-only-bucket",
      name: "read-only-bucket",
      discoveredFrom: "Cloud read",
    });
    const telemetry: DataStore = existingStore({
      storeKey: "telemetry:service-1:Logs",
      name: "checkout · Logs",
      discoveredFrom: "Telemetry",
    });
    const added: DataStore = existingStore({
      storeKey: "manual:warehouse",
      name: "warehouse",
    });

    await discover();

    for (const store of [goneBucket, goneServer, goneTraced]) {
      // Archived with nothing open on it any more, and no risk.
      expect(updatesOf(store)).toEqual([
        {
          isArchived: true,
          openIssueCount: 0,
          highestIssueSeverity: null,
          riskScore: 0,
        },
      ]);
      expect(store.isArchived).toBe(true);
      // Its Timeline says why, by where it was found.
      expect(archivedFeedSpy).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        dataStoreId: store.id,
        discoveredFrom: store.discoveredFrom,
      });
      // Its open issues are resolved, and their alerts with them.
      expect(archivedIssuesSpy).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        dataStoreId: store.id,
      });
      expect(closedAlertsSpy).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        issues: [{ issueId: store.id, why: "its store was archived" }],
      });
    }

    for (const store of [alreadyArchived, cloudRead, telemetry, added]) {
      expect(updatesOf(store)).toEqual([]);
    }

    expect(archivedFeedSpy).toHaveBeenCalledTimes(3);
    expect(archivedIssuesSpy).toHaveBeenCalledTimes(3);
    expect(closedAlertsSpy).toHaveBeenCalledTimes(3);

    expect(storeTable).toHaveLength(7);
  });

  test("issues that cannot be resolved are logged; the store is archived all the same, and the next one too", async () => {
    const first: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::deleted-one",
      name: "deleted-one",
      discoveredFrom: "Cloud inventory",
    });
    const second: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::deleted-two",
      name: "deleted-two",
      discoveredFrom: "Cloud inventory",
    });
    // The stores are archived in id order: the first one's issues fail, whichever it is.
    archivedIssuesSpy.mockImplementation(
      async (data: { dataStoreId: ObjectID }) => {
        if (sameId(first.id, data.dataStoreId)) {
          throw new Error("Postgres went away");
        }

        return [{ issueId: data.dataStoreId, why: "its store was archived" }];
      },
    );
    const errorSpy: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {
        return undefined as never;
      });

    await discover();

    expect(first.isArchived).toBe(true);
    expect(second.isArchived).toBe(true);
    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not resolve the issues of archived store ${first.id!.toString()}:`,
    );
    expect(closedAlertsSpy).toHaveBeenCalledTimes(1);
  });

  test("a store that cannot be recorded is logged, and the others are recorded", async () => {
    resources = [bucket("first-bucket"), bucket("second-bucket")];
    createSpy.mockImplementation((async (
      createBy: CreateBy<DataStore>,
    ): Promise<DataStore> => {
      if (createBy.data.name === "first-bucket") {
        throw new Error("duplicate key value violates unique constraint");
      }

      createBy.data.id = ObjectID.generate();
      storeTable.push(createBy.data);
      return createBy.data;
    }) as never);

    const created: number = await discover();

    expect(created).toBe(1);
    expect(
      storeTable.map((store: DataStore) => {
        return store.name;
      }),
    ).toEqual(["second-bucket"]);
    expect(errorSpy).toHaveBeenCalledWith(
      "DataSecurity: could not record store cloud:aws:AWS S3 Bucket:arn:aws:s3:::first-bucket:",
    );
  });

  test("every column a sweep writes is a column of DataStore", async () => {
    existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
      name: "customer-exports",
      discoveredFrom: "Cloud inventory",
      isArchived: true,
    });
    existingStore({
      storeKey: databaseServerDataStoreKey("gone"),
      name: "gone",
      discoveredFrom: "Database product",
    });
    resources = [
      bucket("customer-exports"),
      resourceOf({
        name: "orders-db",
        type: "AWS::RDS::DBInstance",
        providerResourceId: "arn:aws:rds:us-east-1:123456789012:db:orders-db",
        properties: { StorageEncrypted: true },
        inventoriedAt: INVENTORIED_AT,
        connectionId: CONNECTION_ID,
      }),
    ];

    await discover();

    expect(updateSpy).toHaveBeenCalled();

    for (const call of updateSpy.mock.calls) {
      for (const column of Object.keys(
        (call[0] as { data: JSONObject }).data,
      )) {
        expect({ column, isAColumn: DATA_STORE_COLUMNS.has(column) }).toEqual({
          column,
          isAColumn: true,
        });
      }
    }
  });
});

describe("recordCloudReads", () => {
  function accessEntry(
    overrides: Partial<DataStoreAccessEntry> = {},
  ): DataStoreAccessEntry {
    return {
      principal: "arn:aws:iam::123456789012:role/analytics",
      principalName: "analytics",
      principalType: DataStorePrincipalType.Role,
      accessLevel: DataStoreAccessLevel.Read,
      grantedVia: "Bucket policy",
      isExternal: false,
      isPublic: false,
      ...overrides,
    };
  }

  function readOf(
    name: string,
    overrides: Partial<CloudDataStoreRead> = {},
  ): CloudDataStoreRead {
    return {
      identity: {
        kind: DataStoreKind.AwsS3Bucket,
        name,
        providerResourceId: `arn:aws:s3:::${name}`,
        accountNumber: "123456789012",
        region: "us-east-1",
      },
      posture: {
        readAt: "2026-10-27T11:59:00.000Z",
        publicRead: false,
        encryptedAtRest: true,
      },
      access: [],
      ...overrides,
    };
  }

  function recordReads(stores: Array<CloudDataStoreRead>): Promise<number> {
    const result: CloudDataSecurityReadResult = {
      stores,
      warnings: [],
      complete: true,
    };

    return DataSecurityDiscovery.recordCloudReads({
      projectId: PROJECT_ID,
      cloudConnectionId: CONNECTION_ID,
      provider: DataStoreProvider.Aws,
      result,
    });
  }

  test("a store inventory never listed is made from the read, with all it says", async () => {
    const account: CloudAccount = new CloudAccount(ObjectID.generate());
    account.provider = CloudProvider.AWS;
    account.accountId = "123456789012";
    accounts = [account];
    const lastActivityAt: Date = new Date("2026-10-20T08:00:00.000Z");

    const recorded: number = await recordReads([
      readOf("payments-prod-exports", {
        tags: { owner: "payments" },
        sizeInBytes: 1048576,
        objectCount: 42,
        lastActivityAt,
      }),
    ]);

    expect(recorded).toBe(1);

    const store: DataStore = storeNamed("payments-prod-exports");

    expect(store.storeKey).toBe(
      "cloud:aws:AWS S3 Bucket:arn:aws:s3:::payments-prod-exports",
    );
    expect(store.discoveredFrom).toBe("Cloud read");
    expect(store.provider).toBe(DataStoreProvider.Aws);
    expect(store.providerResourceId).toBe("arn:aws:s3:::payments-prod-exports");
    expect(store.cloudAccountNumber).toBe("123456789012");
    expect(store.cloudAccountId?.toString()).toBe(account.id!.toString());
    expect(store.cloudConnectionId?.toString()).toBe(CONNECTION_ID.toString());
    expect(store.region).toBe("us-east-1");
    expect(store.cloudTags).toEqual({ owner: "payments" });
    expect(store.posture).toEqual({
      readAt: "2026-10-27T11:59:00.000Z",
      publicRead: false,
      encryptedAtRest: true,
    });
    expect(store.configurationReadAt).toEqual(NOW);
    expect(store.environment).toBe(DataStoreEnvironment.Production);
    expect(store.sizeInBytes).toBe(1048576);
    expect(store.objectCount).toBe(42);
    expect(store.lastActivityAt).toEqual(lastActivityAt);
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });

  test("a read posture without a time is dated now, and replaces what inventory knew", async () => {
    const store: DataStore = existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
      name: "customer-exports",
      discoveredFrom: "Cloud inventory",
      posture: { readAt: "2026-10-01T00:00:00.000Z", publicRead: true },
    });

    await recordReads([
      readOf("customer-exports", { posture: { publicRead: false } }),
    ]);

    expect(updatesOf(store)[0]!["posture"]).toEqual({
      publicRead: false,
      readAt: NOW.toISOString(),
    });
    expect(updatesOf(store)[0]).not.toHaveProperty("postureIsFull");
    expect(store.posture).toEqual({
      publicRead: false,
      readAt: NOW.toISOString(),
    });
    expect(store.discoveredFrom).toBe("Cloud inventory");
  });

  test("who can reach the store is written one entry per principal, level and grant", async () => {
    const grant: DataStoreAccessEntry = accessEntry({
      lastUsedAt: new Date("2026-10-25T10:00:00.000Z"),
    });
    const anyone: DataStoreAccessEntry = accessEntry({
      principal: "*",
      principalName: undefined,
      principalType: DataStorePrincipalType.Public,
      grantedVia: "ACL: AllUsers",
      isPublic: true,
    });

    await recordReads([
      readOf("customer-exports", { access: [grant, anyone] }),
    ]);

    const store: DataStore = storeNamed("customer-exports");

    expect(accessTable).toHaveLength(2);

    const row: DataStoreAccess = accessTable.find((entry: DataStoreAccess) => {
      return entry.accessKey === getDataStoreAccessKey(grant);
    })!;

    expect(row.accessKey).toBe(
      "arn:aws:iam::123456789012:role/analytics|Read|Bucket policy",
    );
    expect(row.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(row.dataStoreId?.toString()).toBe(store.id!.toString());
    expect(row.principal).toBe("arn:aws:iam::123456789012:role/analytics");
    expect(row.principalName).toBe("analytics");
    expect(row.principalType).toBe(DataStorePrincipalType.Role);
    expect(row.accessLevel).toBe(DataStoreAccessLevel.Read);
    expect(row.grantedVia).toBe("Bucket policy");
    expect(row.isExternal).toBe(false);
    expect(row.isPublic).toBe(false);
    expect(row.lastUsedAt).toEqual(new Date("2026-10-25T10:00:00.000Z"));
    expect(row.firstSeenAt).toEqual(NOW);
    expect(row.lastSeenAt).toEqual(NOW);

    const publicRow: DataStoreAccess = accessTable.find(
      (entry: DataStoreAccess) => {
        return entry.isPublic === true;
      },
    )!;

    expect(publicRow.principalName).toBeUndefined();
    expect(publicRow.lastUsedAt).toBeUndefined();
  });

  test("a grant seen again is kept; one the cloud no longer reports goes, unless traffic showed it", async () => {
    await recordReads([
      readOf("customer-exports", {
        access: [
          accessEntry(),
          accessEntry({ principal: "arn:aws:iam::123456789012:role/old-etl" }),
        ],
      }),
    ]);

    const store: DataStore = storeNamed("customer-exports");
    const traced: DataStoreAccess = new DataStoreAccess(ObjectID.generate());
    traced.dataStoreId = store.id!;
    traced.accessKey = "service:checkout|Read|Seen in traces";
    traced.isSeenInTraces = true;
    accessTable.push(traced);

    const keptId: string = accessTable
      .find((entry: DataStoreAccess) => {
        return entry.accessKey === getDataStoreAccessKey(accessEntry());
      })!
      .id!.toString();

    clock = new Date(NOW.getTime() + 60 * 60 * 1000);
    accessCreateSpy.mockClear();

    await recordReads([
      readOf("customer-exports", {
        access: [accessEntry({ accessLevel: DataStoreAccessLevel.Read })],
      }),
    ]);

    expect(accessCreateSpy).not.toHaveBeenCalled();
    // Exactly as its row says: not written, and seen within the half day.
    expect(accessUpdateSpy).not.toHaveBeenCalled();
    expect(accessDeleteSpy).toHaveBeenCalledTimes(1);
    expect(
      accessTable
        .map((entry: DataStoreAccess): string => {
          return entry.accessKey || "";
        })
        .sort(),
    ).toEqual([
      "arn:aws:iam::123456789012:role/analytics|Read|Bucket policy",
      "service:checkout|Read|Seen in traces",
    ]);
    expect(
      accessTable.find((entry: DataStoreAccess) => {
        return entry.id?.toString() === keptId;
      })?.lastSeenAt,
    ).toEqual(NOW);
  });

  test("a grant read again unchanged is marked seen twice a day, in bulk, and never rewritten (#12363)", async () => {
    const entries: Array<DataStoreAccessEntry> = [
      accessEntry(),
      accessEntry({ principal: "arn:aws:iam::123456789012:role/etl" }),
    ];

    await recordReads([readOf("customer-exports", { access: entries })]);

    const ids: Array<string> = accessTable.map(
      (entry: DataStoreAccess): string => {
        return entry.id!.toString();
      },
    );

    accessSeenSpy.mockClear();
    clock = new Date(NOW.getTime() + 6 * 60 * 60 * 1000);
    await recordReads([readOf("customer-exports", { access: entries })]);

    // Seen six hours ago: nothing to mark.
    expect(accessSeenSpy).toHaveBeenCalledTimes(1);
    expect(
      (accessSeenSpy.mock.calls[0]![0] as { dataStoreAccessIds: Array<string> })
        .dataStoreAccessIds,
    ).toEqual([]);

    accessSeenSpy.mockClear();
    clock = new Date(NOW.getTime() + ACCESS_SEEN_REFRESH_IN_MS + 1000);
    await recordReads([readOf("customer-exports", { access: entries })]);

    expect(accessUpdateSpy).not.toHaveBeenCalled();
    expect(accessCreateSpy).toHaveBeenCalledTimes(1);
    expect(accessDeleteSpy).not.toHaveBeenCalled();
    expect(accessSeenSpy).toHaveBeenCalledTimes(1);

    const seen: {
      projectId: ObjectID;
      dataStoreAccessIds: Array<ObjectID>;
      seenAt: Date;
      notSeenSince: Date;
    } = accessSeenSpy.mock.calls[0]![0] as {
      projectId: ObjectID;
      dataStoreAccessIds: Array<ObjectID>;
      seenAt: Date;
      notSeenSince: Date;
    };

    expect(seen.projectId).toEqual(PROJECT_ID);
    expect(
      seen.dataStoreAccessIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual(ids);
    expect(seen.seenAt).toEqual(clock);
    expect(seen.notSeenSince).toEqual(
      new Date(clock.getTime() - ACCESS_SEEN_REFRESH_IN_MS),
    );

    for (const entry of accessTable) {
      expect(entry.lastSeenAt).toEqual(clock);
    }
  });

  test("a grant that changed in the cloud is updated with only what changed", async () => {
    await recordReads([
      readOf("customer-exports", { access: [accessEntry()] }),
    ]);

    clock = new Date(NOW.getTime() + 60 * 60 * 1000);

    await recordReads([
      readOf("customer-exports", {
        access: [
          accessEntry({
            isExternal: true,
            lastUsedAt: new Date("2026-10-27T12:30:00.000Z"),
          }),
        ],
      }),
    ]);

    expect(accessUpdateSpy).toHaveBeenCalledTimes(1);
    expect(
      (accessUpdateSpy.mock.calls[0]![0] as { data: JSONObject }).data,
    ).toEqual({
      isExternal: true,
      lastUsedAt: new Date("2026-10-27T12:30:00.000Z"),
      lastSeenAt: clock,
    });
    expect(accessTable).toHaveLength(1);
    expect(accessTable[0]!.isExternal).toBe(true);
  });

  test("a grant added in the cloud is made, beside the ones already there", async () => {
    await recordReads([
      readOf("customer-exports", { access: [accessEntry()] }),
    ]);
    accessCreateSpy.mockClear();

    await recordReads([
      readOf("customer-exports", {
        access: [
          accessEntry(),
          accessEntry({
            principal: "*",
            principalType: DataStorePrincipalType.Public,
            grantedVia: "ACL: AllUsers",
            isPublic: true,
          }),
        ],
      }),
    ]);

    expect(accessCreateSpy).toHaveBeenCalledTimes(1);
    expect(
      (
        accessCreateSpy.mock.calls[0]![0] as { items: Array<DataStoreAccess> }
      ).items.map((item: DataStoreAccess): string => {
        return item.accessKey || "";
      }),
    ).toEqual(["*|Read|ACL: AllUsers"]);
    expect(
      (accessCreateSpy.mock.calls[0]![0] as { props: JSONObject }).props,
    ).toEqual({ isRoot: true });
    expect(accessUpdateSpy).not.toHaveBeenCalled();
    expect(accessTable).toHaveLength(2);
  });

  test("grants revoked in the cloud are removed in one statement, pinned to the project", async () => {
    await recordReads([
      readOf("customer-exports", {
        access: [
          accessEntry(),
          accessEntry({ principal: "arn:aws:iam::123456789012:role/a" }),
          accessEntry({ principal: "arn:aws:iam::123456789012:role/b" }),
        ],
      }),
    ]);

    await recordReads([
      readOf("customer-exports", { access: [accessEntry()] }),
    ]);

    expect(accessDeleteSpy).toHaveBeenCalledTimes(1);

    const deleteBy: { query: JSONObject; props: JSONObject; limit: number } =
      accessDeleteSpy.mock.calls[0]![0] as {
        query: JSONObject;
        props: JSONObject;
        limit: number;
      };

    expect(deleteBy.query["projectId"]).toEqual(PROJECT_ID);
    expect(idsOfCondition(deleteBy.query["_id"])).toHaveLength(2);
    expect(deleteBy.limit).toBe(2);
    expect(deleteBy.props).toEqual({ isRoot: true });
    expect(
      accessTable.map((entry: DataStoreAccess): string => {
        return entry.accessKey || "";
      }),
    ).toEqual([getDataStoreAccessKey(accessEntry())]);
  });

  test("grants revoked by the thousand are removed a thousand a statement, each id bound once", async () => {
    const grants: (count: number) => Array<DataStoreAccessEntry> = (
      count: number,
    ): Array<DataStoreAccessEntry> => {
      return Array.from(
        { length: count },
        (_: unknown, index: number): DataStoreAccessEntry => {
          return accessEntry({ principal: `role-${index}` });
        },
      );
    };

    await recordReads([
      readOf("first", { access: grants(800) }),
      readOf("second", { access: grants(700) }),
    ]);

    expect(accessTable).toHaveLength(1500);

    await recordReads([readOf("first"), readOf("second")]);

    expect(
      accessDeleteSpy.mock.calls.map((call: Array<unknown>): number => {
        const deleteBy: { query: JSONObject; limit: number } = call[0] as {
          query: JSONObject;
          limit: number;
        };

        expect(idsOfCondition(deleteBy.query["_id"])).toHaveLength(
          deleteBy.limit,
        );

        return deleteBy.limit;
      }),
    ).toEqual([ACCESS_REVOKE_BATCH_SIZE, 1500 - ACCESS_REVOKE_BATCH_SIZE]);
    expect(accessTable).toEqual([]);
  });

  test("a read that names one grant twice records it once, public if either says so", async () => {
    const recorded: number = await recordReads([
      readOf("customer-exports", {
        access: [
          accessEntry({ isUnused: true }),
          accessEntry({ principalName: "Analytics", isPublic: true }),
          accessEntry({ principal: "arn:aws:iam::123456789012:role/etl" }),
        ],
      }),
    ]);

    // Before, the second of the two failed the store's whole recording.
    expect(recorded).toBe(1);
    expect(errorSpy).not.toHaveBeenCalled();
    expect(accessTable).toHaveLength(2);

    const merged: DataStoreAccess = accessTable.find(
      (entry: DataStoreAccess): boolean => {
        return entry.accessKey === getDataStoreAccessKey(accessEntry());
      },
    )!;

    expect(merged.isPublic).toBe(true);
    expect(merged.isUnused).toBe(false);
    expect(merged.principalName).toBe("analytics");
  });

  test("a grant traces saw that the read also reports is brought up to date, and still kept when the read drops it", async () => {
    await recordReads([readOf("customer-exports")]);

    const store: DataStore = storeNamed("customer-exports");
    const traced: DataStoreAccess = new DataStoreAccess(ObjectID.generate());
    traced.dataStoreId = store.id!;
    traced.accessKey = getDataStoreAccessKey(accessEntry());
    traced.principal = accessEntry().principal;
    traced.isSeenInTraces = true;
    accessTable.push(traced);

    await recordReads([
      readOf("customer-exports", { access: [accessEntry()] }),
    ]);

    expect(accessCreateSpy).not.toHaveBeenCalled();
    expect(updatesOfAccess(traced)).toHaveLength(1);
    expect(traced.grantedVia).toBe("Bucket policy");

    await recordReads([readOf("customer-exports")]);

    expect(accessDeleteSpy).not.toHaveBeenCalled();
    expect(accessTable).toEqual([traced]);
  });

  test("a store read twice in one read is recorded once, as last read", async () => {
    const recorded: number = await recordReads([
      readOf("customer-exports", {
        tags: { owner: "first" },
        access: [accessEntry()],
      }),
      readOf("customer-exports", {
        tags: { owner: "second" },
        access: [accessEntry({ principal: "arn:aws:iam::1:role/second" })],
      }),
    ]);

    expect(recorded).toBe(1);
    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(storeNamed("customer-exports").cloudTags).toEqual({
      owner: "second",
    });
    expect(
      accessTable.map((entry: DataStoreAccess): string => {
        return entry.principal || "";
      }),
    ).toEqual(["arn:aws:iam::1:role/second"]);
  });

  test("a store read exactly as before is only stamped as read, with the posture's time, in one statement", async () => {
    const stores: Array<DataStore> = ["first", "second"].map(
      (name: string): DataStore => {
        return existingStore({
          storeKey: `cloud:aws:AWS S3 Bucket:arn:aws:s3:::${name}`,
          name,
          discoveredFrom: "Cloud inventory",
        });
      },
    );

    await recordReads([readOf("first"), readOf("second")]);
    updateSpy.mockClear();
    markReadSpy.mockClear();
    queueSpy.mockClear();

    clock = new Date(NOW.getTime() + 60 * 60 * 1000);
    const recorded: number = await recordReads([
      readOf("first", {
        posture: {
          readAt: "2026-10-27T12:59:00.000Z",
          publicRead: false,
          encryptedAtRest: true,
        },
      }),
      readOf("second", {
        posture: {
          readAt: "2026-10-27T12:59:00.000Z",
          publicRead: false,
          encryptedAtRest: true,
        },
      }),
    ]);

    expect(recorded).toBe(2);
    expect(updateSpy).not.toHaveBeenCalled();
    expect(markReadSpy).toHaveBeenCalledTimes(1);
    expect(markReadSpy.mock.calls[0]![0]).toEqual({
      projectId: PROJECT_ID,
      dataStoreIds: stores.map((store: DataStore): ObjectID => {
        return store.id!;
      }),
      readAt: clock,
      postureReadAt: "2026-10-27T12:59:00.000Z",
    });

    for (const store of stores) {
      // When it was read moves on, so a fix waiting on a read sees it.
      expect(store.configurationReadAt).toEqual(clock);
      expect(store.posture?.readAt).toBe("2026-10-27T12:59:00.000Z");
      expect(store.lastSeenAt).toEqual(clock);
    }

    // The evaluation is queued after every read, as before.
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });

  test("a store whose read failed to be stamped is logged, and its access left for the next read", async () => {
    existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
      name: "customer-exports",
      discoveredFrom: "Cloud inventory",
    });
    await recordReads([readOf("customer-exports")]);
    accessFindSpy.mockClear();
    markReadSpy.mockRejectedValue(new Error("Postgres went away"));

    const recorded: number = await recordReads([
      readOf("customer-exports", { access: [accessEntry()] }),
    ]);

    expect(recorded).toBe(0);
    expect(accessFindSpy).not.toHaveBeenCalled();
    expect(accessTable).toEqual([]);
    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not record the reads of 1 stores of project ${PROJECT_ID.toString()}:`,
    );
  });

  test("a batch of stores whose access cannot be written is tried a store at a time; the others are recorded", async () => {
    const reads: Array<CloudDataStoreRead> = Array.from(
      { length: 3 },
      (_: unknown, index: number): CloudDataStoreRead => {
        return readOf(`bucket-${index}`, {
          access: [accessEntry({ principal: `role-${index}` })],
        });
      },
    );
    accessCreateSpy.mockImplementation((async (createManyBy: {
      items: Array<DataStoreAccess>;
    }): Promise<Array<DataStoreAccess>> => {
      if (
        createManyBy.items.some((item: DataStoreAccess): boolean => {
          return item.principal === "role-1";
        })
      ) {
        throw new Error("Postgres went away");
      }

      for (const item of createManyBy.items) {
        item.id = ObjectID.generate();
        accessTable.push(item);
      }

      return createManyBy.items;
    }) as never);

    const recorded: number = await recordReads(reads);

    expect(recorded).toBe(2);
    // The batch, then each of its stores.
    expect(accessCreateSpy).toHaveBeenCalledTimes(4);
    expect(
      accessTable
        .map((entry: DataStoreAccess): string => {
          return entry.principal || "";
        })
        .sort(),
    ).toEqual(["role-0", "role-2"]);
    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not record the access of store ${storeNamed("bucket-1").id!.toString()}:`,
    );
  });

  test("an unchanged read of 1,000 stores with 50 grants each takes fewer than 100 statements (#12363)", async () => {
    const storeCount: number = 1000;
    const grantsPerStore: number = 50;
    const reads: Array<CloudDataStoreRead> = Array.from(
      { length: storeCount },
      (_: unknown, index: number): CloudDataStoreRead => {
        return readOf(`bucket-${index}`, {
          access: Array.from(
            { length: grantsPerStore },
            (__: unknown, grant: number): DataStoreAccessEntry => {
              return accessEntry({
                principal: `arn:aws:iam::123456789012:role/r-${grant}`,
              });
            },
          ),
        });
      },
    );

    await recordReads(reads);

    expect(accessTable).toHaveLength(storeCount * grantsPerStore);

    const spies: Array<jest.SpyInstance> = [
      storesSpy,
      createSpy,
      updateSpy,
      markReadSpy,
      accessFindSpy,
      accessCreateSpy,
      accessUpdateSpy,
      accessDeleteSpy,
      accessSeenSpy,
    ];

    for (const spy of spies) {
      spy.mockClear();
    }

    // A day on: every grant is due its mark, the worst case.
    clock = new Date(NOW.getTime() + 24 * 60 * 60 * 1000);
    const recorded: number = await recordReads(reads);

    expect(recorded).toBe(storeCount);
    expect(createSpy).not.toHaveBeenCalled();
    expect(updateSpy).not.toHaveBeenCalled();
    expect(accessCreateSpy).not.toHaveBeenCalled();
    expect(accessUpdateSpy).not.toHaveBeenCalled();
    expect(accessDeleteSpy).not.toHaveBeenCalled();

    // Each read one statement; each bulk mark one a thousand rows.
    const bulkStatements: (spy: jest.SpyInstance, key: string) => number = (
      spy: jest.SpyInstance,
      key: string,
    ): number => {
      return spy.mock.calls.reduce(
        (total: number, call: Array<unknown>): number => {
          return (
            total +
            Math.ceil(
              ((call[0] as Record<string, Array<unknown>>)[key] || []).length /
                1000,
            )
          );
        },
        0,
      );
    };
    const statements: number =
      storesSpy.mock.calls.length +
      accessFindSpy.mock.calls.length +
      bulkStatements(markReadSpy, "dataStoreIds") +
      bulkStatements(accessSeenSpy, "dataStoreAccessIds");

    expect(storesSpy).toHaveBeenCalledTimes(1);
    expect(markReadSpy).toHaveBeenCalledTimes(1);
    // A hundred stores' entries at a time: a full page, then the empty one after it.
    expect(accessFindSpy).toHaveBeenCalledTimes(
      Math.ceil(storeCount / ACCESS_STORES_PER_BATCH) * 2,
    );
    expect(accessSeenSpy).toHaveBeenCalledTimes(1);
    expect(
      (
        accessSeenSpy.mock.calls[0]![0] as {
          dataStoreAccessIds: Array<ObjectID>;
        }
      ).dataStoreAccessIds,
    ).toHaveLength(storeCount * grantsPerStore);
    // Was ~53,000: an UPDATE a store and a grant, and a SELECT a store twice.
    expect(statements).toBeLessThan(100);
  });

  test("a read that cannot be recorded is logged; the others are, and the evaluation is queued anyway", async () => {
    createSpy.mockImplementation((async (
      createBy: CreateBy<DataStore>,
    ): Promise<DataStore> => {
      if (createBy.data.name === "broken") {
        throw new Error("Postgres went away");
      }

      createBy.data.id = ObjectID.generate();
      storeTable.push(createBy.data);
      return createBy.data;
    }) as never);

    const recorded: number = await recordReads([
      readOf("broken"),
      readOf("customer-exports"),
    ]);

    expect(recorded).toBe(1);
    expect(errorSpy).toHaveBeenCalledWith(
      "DataSecurity: could not record the read of arn:aws:s3:::broken:",
    );
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });

  test("an empty read still queues the evaluation", async () => {
    expect(await recordReads([])).toBe(0);
    expect(queueSpy).toHaveBeenCalledTimes(1);
  });

  test("every column a read writes is a column of its table", async () => {
    const accessColumns: Set<string> = new Set(
      Object.keys(getTableColumns(new DataStoreAccess())),
    );

    existingStore({
      storeKey: "cloud:aws:AWS S3 Bucket:arn:aws:s3:::customer-exports",
      name: "customer-exports",
      discoveredFrom: "Cloud inventory",
    });

    await recordReads([
      readOf("customer-exports", {
        access: [accessEntry({ lastUsedAt: NOW })],
        sizeInBytes: 1,
        objectCount: 1,
        lastActivityAt: NOW,
      }),
    ]);
    // Everything a read says, changed: each column written once more.
    await recordReads([
      readOf("customer-exports", {
        access: [
          accessEntry({
            principalName: "renamed",
            principalType: DataStorePrincipalType.User,
            isExternal: true,
            isPublic: true,
            isUnused: true,
            lastUsedAt: new Date(NOW.getTime() + 1000),
          }),
        ],
        tags: { owner: "data" },
        sizeInBytes: 2,
        objectCount: 2,
        lastActivityAt: new Date(NOW.getTime() + 1000),
        posture: { readAt: NOW.toISOString(), publicRead: true },
      }),
    ]);

    expect(updateSpy).toHaveBeenCalledTimes(2);

    for (const call of updateSpy.mock.calls) {
      for (const column of Object.keys(
        (call[0] as { data: JSONObject }).data,
      )) {
        expect({ column, isAColumn: DATA_STORE_COLUMNS.has(column) }).toEqual({
          column,
          isAColumn: true,
        });
      }
    }

    expect(accessUpdateSpy).toHaveBeenCalledTimes(1);
    expect(
      Object.keys(
        (accessUpdateSpy.mock.calls[0]![0] as { data: JSONObject }).data,
      ).sort(),
    ).toEqual(
      [
        "principalName",
        "principalType",
        "isExternal",
        "isPublic",
        "isUnused",
        "lastUsedAt",
        "lastSeenAt",
      ].sort(),
    );

    // And every column a new entry is made with.
    const made: Array<string> = Object.keys(
      getAccessColumns(
        accessEntry({
          lastUsedAt: NOW,
          isUnused: true,
        }),
      ),
    );

    for (const column of [
      ...made,
      ...Object.keys(
        (accessUpdateSpy.mock.calls[0]![0] as { data: JSONObject }).data,
      ),
    ]) {
      expect({ column, isAColumn: accessColumns.has(column) }).toEqual({
        column,
        isAColumn: true,
      });
    }
  });
});

describe("ensureTelemetryStore", () => {
  const SERVICE_ID: ObjectID = new ObjectID(
    "55555555-5555-4555-8555-555555555555",
  );

  test("a service's telemetry of one signal becomes a store the first time it is scanned", async () => {
    const id: ObjectID | null =
      await DataSecurityDiscovery.ensureTelemetryStore({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        serviceName: "checkout-staging",
        kind: DataStoreKind.TelemetryLogs,
      });

    const store: DataStore = storeTable[0]!;

    expect(id?.toString()).toBe(store.id!.toString());
    expect(store.storeKey).toBe(
      telemetryDataStoreKey({
        serviceId: SERVICE_ID.toString(),
        kind: DataStoreKind.TelemetryLogs,
      }),
    );
    expect(store.storeKey).toBe(`telemetry:${SERVICE_ID.toString()}:Logs`);
    expect(store.name).toBe("checkout-staging · Logs");
    expect(store.kind).toBe(DataStoreKind.TelemetryLogs);
    expect(store.provider).toBe(DataStoreProvider.OneUptime);
    expect(store.family).toBe(DataStoreFamily.Telemetry);
    expect(store.discoveredFrom).toBe("Telemetry");
    expect(store.serviceId?.toString()).toBe(SERVICE_ID.toString());
    expect(store.environment).toBe(DataStoreEnvironment.Staging);
    expect(store.firstSeenAt).toEqual(NOW);
    expect(store.lastSeenAt).toEqual(NOW);
  });

  test("a session replay store belongs to no service", async () => {
    await DataSecurityDiscovery.ensureTelemetryStore({
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      serviceName: "storefront",
      kind: DataStoreKind.TelemetrySessionReplays,
    });

    expect(storeTable[0]!.serviceId).toBeUndefined();
    expect(storeTable[0]!.name).toBe("storefront · Session Replays");
  });

  test("a store that exists is marked seen and brought back, never made again", async () => {
    const existing: DataStore = existingStore({
      storeKey: `telemetry:${SERVICE_ID.toString()}:Traces`,
      name: "checkout · Traces",
      discoveredFrom: "Telemetry",
      isArchived: true,
    });

    const id: ObjectID | null =
      await DataSecurityDiscovery.ensureTelemetryStore({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        serviceName: "checkout",
        kind: DataStoreKind.TelemetryTraces,
      });

    expect(id?.toString()).toBe(existing.id!.toString());
    expect(createSpy).not.toHaveBeenCalled();
    expect(updatesOf(existing)).toEqual([
      { lastSeenAt: NOW, isArchived: false },
    ]);
  });

  test("when another scan made it first, its store is the one returned", async () => {
    createSpy.mockImplementation((async (
      createBy: CreateBy<DataStore>,
    ): Promise<DataStore> => {
      const raced: DataStore = new DataStore(ObjectID.generate());
      raced.storeKey = createBy.data.storeKey!;
      storeTable.push(raced);
      throw new Error("duplicate key value violates unique constraint");
    }) as never);

    const id: ObjectID | null =
      await DataSecurityDiscovery.ensureTelemetryStore({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        serviceName: "checkout",
        kind: DataStoreKind.TelemetryExceptions,
      });

    expect(id?.toString()).toBe(storeTable[0]!.id!.toString());
    expect(errorSpy).not.toHaveBeenCalled();
  });

  test("a store that cannot be made at all is logged, and nothing is returned", async () => {
    createSpy.mockRejectedValue(new Error("Postgres went away"));

    const id: ObjectID | null =
      await DataSecurityDiscovery.ensureTelemetryStore({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        serviceName: "checkout",
        kind: DataStoreKind.TelemetryAiConversations,
      });

    expect(id).toBeNull();
    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not record the AI Conversations store of ${SERVICE_ID.toString()}:`,
    );
  });
});

/*
 * What a store's row needs written (getStoreChanges): only what differs
 * from what the source found, compared as Postgres gives the row back.
 */
describe("getStoreChanges", () => {
  const RESOURCE_ID: ObjectID = new ObjectID(
    "55555555-5555-4555-8555-555555555555",
  );

  function inventoried(columns: JSONObject = {}): DiscoveredStore {
    return {
      storeKey: "cloud:aws:AWS RDS Instance:arn:aws:rds:db:orders-db",
      name: "orders-db",
      kind: DataStoreKind.AwsRdsInstance,
      discoveredFrom: "Cloud inventory",
      columns: {
        name: "orders-db",
        cloudResourceId: RESOURCE_ID,
        providerResourceId: "arn:aws:rds:db:orders-db",
        cloudAccountNumber: "123456789012",
        region: "us-east-1",
        cloudTags: { team: "payments", env: "prod" },
        environment: DataStoreEnvironment.Production,
        posture: {
          readAt: INVENTORIED_AT.toISOString(),
          encryptedAtRest: true,
          publicNetworkAccess: false,
          deletionProtection: undefined,
          backupRetentionDays: 7,
          backupsEnabled: true,
        },
        ...columns,
      },
    };
  }

  // The row as Postgres hands it back: new objects, keys in its own order.
  function rowOf(store: DiscoveredStore, columns: JSONObject = {}): DataStore {
    const row: DataStore = new DataStore(ObjectID.generate());
    row.storeKey = store.storeKey;
    row.discoveredFrom = store.discoveredFrom;
    row.name = store.name;
    row.cloudResourceId = new ObjectID(RESOURCE_ID.toString());
    row.providerResourceId = "arn:aws:rds:db:orders-db";
    row.cloudAccountNumber = "123456789012";
    row.region = "us-east-1";
    row.cloudTags = { env: "prod", team: "payments" };
    row.environment = DataStoreEnvironment.Production;
    row.posture = {
      backupsEnabled: true,
      backupRetentionDays: 7,
      publicNetworkAccess: false,
      encryptedAtRest: true,
      readAt: INVENTORIED_AT.toISOString(),
    };

    for (const [column, value] of Object.entries(columns)) {
      row.setColumnValue(column, value);
    }

    return row;
  }

  test("a store found as its row says needs nothing written", () => {
    const store: DiscoveredStore = inventoried();

    expect(getStoreChanges({ store, existing: rowOf(store) })).toEqual({
      changed: {},
      isPostureChanged: false,
    });
  });

  test("only the columns that differ are written", () => {
    const store: DiscoveredStore = inventoried({
      cloudTags: { team: "payments", env: "prod", owner: "data" },
      region: "eu-west-1",
    });

    expect(getStoreChanges({ store, existing: rowOf(store) })).toEqual({
      changed: {
        cloudTags: { team: "payments", env: "prod", owner: "data" },
        region: "eu-west-1",
      },
      isPostureChanged: false,
    });
  });

  test("a posture read again with the same facts is no change; one whose facts moved is", () => {
    const store: DiscoveredStore = inventoried();
    const later: JSONObject = {
      ...(store.columns["posture"] as JSONObject),
      readAt: "2026-10-27T11:45:00.000Z",
    };

    expect(
      getStoreChanges({
        store: inventoried({ posture: later }),
        existing: rowOf(store),
      }).changed,
    ).toEqual({});

    const opened: JSONObject = { ...later, publicNetworkAccess: true };
    const changes: { changed: JSONObject; isPostureChanged: boolean } =
      getStoreChanges({
        store: inventoried({ posture: opened }),
        existing: rowOf(store),
      });

    expect(changes.changed).toEqual({ posture: opened });
    expect(changes.isPostureChanged).toBe(true);
  });

  test("inventory's posture never replaces one a read or a scan wrote", () => {
    const opened: DiscoveredStore = inventoried({
      posture: {
        readAt: INVENTORIED_AT.toISOString(),
        encryptedAtRest: false,
      },
    });

    // Read when its configuration was: a scan's, or a read's.
    expect(
      getStoreChanges({
        store: opened,
        existing: rowOf(opened, {
          configurationReadAt: new Date("2026-10-26T00:00:00.000Z"),
        }),
      }).changed,
    ).toEqual({});

    // Found first by a read.
    expect(
      getStoreChanges({
        store: opened,
        existing: rowOf(opened, { discoveredFrom: "Cloud read" }),
      }).changed,
    ).toEqual({});

    // Inventory's own: it follows inventory.
    expect(
      getStoreChanges({ store: opened, existing: rowOf(opened) }).changed,
    ).toEqual({ posture: opened.columns["posture"] });

    // None yet: inventory's fills it.
    expect(
      getStoreChanges({
        store: opened,
        existing: rowOf(opened, { posture: null }),
      }).changed,
    ).toEqual({ posture: opened.columns["posture"] });
  });

  test("a read's posture replaces whatever posture the row holds, when its facts differ", () => {
    const store: DiscoveredStore = inventoried({
      posture: { readAt: NOW.toISOString(), encryptedAtRest: false },
      postureIsFull: true,
      configurationReadAt: NOW,
    });
    const changes: { changed: JSONObject; isPostureChanged: boolean } =
      getStoreChanges({
        store,
        existing: rowOf(store, { configurationReadAt: INVENTORIED_AT }),
      });

    // When it was read is the caller's to write: never a change on its own.
    expect(changes.changed).toEqual({
      posture: { readAt: NOW.toISOString(), encryptedAtRest: false },
    });
    expect(changes.isPostureChanged).toBe(true);
  });

  test("an environment once known stays; one nobody knows is filled in", () => {
    const store: DiscoveredStore = inventoried({
      environment: DataStoreEnvironment.Staging,
    });

    expect(getStoreChanges({ store, existing: rowOf(store) }).changed).toEqual(
      {},
    );
    expect(
      getStoreChanges({
        store,
        existing: rowOf(store, { environment: DataStoreEnvironment.Unknown }),
      }).changed,
    ).toEqual({ environment: DataStoreEnvironment.Staging });
  });

  test("values compare as Postgres keeps them: a cut name, a bigint as text, a time, an id", () => {
    const store: DiscoveredStore = {
      ...inventoried({
        sizeInBytes: 1048576,
        objectCount: 42,
        lastActivityAt: new Date("2026-10-20T08:00:00.000Z"),
        cloudConnectionId: CONNECTION_ID,
      }),
      name: "n".repeat(600),
    };
    const existing: DataStore = rowOf(store, {
      name: "n".repeat(500),
      sizeInBytes: "1048576",
      objectCount: "42",
      lastActivityAt: new Date("2026-10-20T08:00:00.000Z"),
      cloudConnectionId: new ObjectID(CONNECTION_ID.toString()),
    });

    expect(getStoreChanges({ store, existing }).changed).toEqual({});
  });

  test("a value the source leaves out is not written; one it empties is", () => {
    const store: DiscoveredStore = inventoried({
      cloudTags: {},
      cloudConnectionId: undefined,
    });
    const existing: DataStore = rowOf(store, {
      cloudConnectionId: CONNECTION_ID,
    });

    expect(getStoreChanges({ store, existing }).changed).toEqual({
      cloudTags: {},
    });
  });
});

describe("mergeAccessEntries and getAccessColumns", () => {
  function entryOf(
    overrides: Partial<DataStoreAccessEntry> = {},
  ): DataStoreAccessEntry {
    return {
      principal: "arn:aws:iam::123456789012:role/etl",
      principalType: DataStorePrincipalType.Role,
      accessLevel: DataStoreAccessLevel.Write,
      grantedVia: "IAM policy",
      isExternal: false,
      isPublic: false,
      ...overrides,
    };
  }

  test("one entry per principal, level and grant: public or external if either says so", () => {
    const merged: Map<string, DataStoreAccessEntry> = mergeAccessEntries([
      entryOf({
        isUnused: true,
        lastUsedAt: new Date("2026-01-01T00:00:00.000Z"),
      }),
      entryOf({ accessLevel: DataStoreAccessLevel.Read }),
      entryOf({
        principalName: "ETL",
        isExternal: true,
        isUnused: false,
        lastUsedAt: new Date("2026-06-01T00:00:00.000Z"),
      }),
      entryOf({ isPublic: true }),
    ]);

    expect([...merged.keys()]).toEqual([
      "arn:aws:iam::123456789012:role/etl|Write|IAM policy",
      "arn:aws:iam::123456789012:role/etl|Read|IAM policy",
    ]);
    expect(
      merged.get("arn:aws:iam::123456789012:role/etl|Write|IAM policy"),
    ).toEqual({
      ...entryOf(),
      principalName: "ETL",
      isExternal: true,
      isPublic: true,
      // Unused only if every sighting says so.
      isUnused: false,
      lastUsedAt: new Date("2026-06-01T00:00:00.000Z"),
    });
  });

  test("an entry's columns: unknown use is not unused, and what the read left out is not written", () => {
    expect(getAccessColumns(entryOf())).toEqual({
      principal: "arn:aws:iam::123456789012:role/etl",
      principalType: DataStorePrincipalType.Role,
      accessLevel: DataStoreAccessLevel.Write,
      grantedVia: "IAM policy",
      isExternal: false,
      isPublic: false,
      isUnused: false,
    });

    const columns: JSONObject = getAccessColumns(
      entryOf({
        principal: "p".repeat(600),
        grantedVia: "g".repeat(600),
        principalName: "n".repeat(600),
        lastUsedAt: NOW,
        isUnused: true,
      }),
    );

    expect((columns["principal"] as string).length).toBe(500);
    expect((columns["grantedVia"] as string).length).toBe(500);
    expect((columns["principalName"] as string).length).toBe(500);
    expect(columns["lastUsedAt"]).toEqual(NOW);
    expect(columns["isUnused"]).toBe(true);
  });
});

describe("planAccessWrites", () => {
  const STORE_ID: ObjectID = new ObjectID(
    "66666666-6666-4666-8666-666666666666",
  );
  const OTHER_STORE_ID: ObjectID = new ObjectID(
    "77777777-7777-4777-8777-777777777777",
  );
  const NOT_SEEN_SINCE: Date = new Date(
    NOW.getTime() - ACCESS_SEEN_REFRESH_IN_MS,
  );

  function entryOf(
    principal: string,
    overrides: Partial<DataStoreAccessEntry> = {},
  ): DataStoreAccessEntry {
    return {
      principal,
      principalType: DataStorePrincipalType.Role,
      accessLevel: DataStoreAccessLevel.Read,
      grantedVia: "Bucket policy",
      isExternal: false,
      isPublic: false,
      ...overrides,
    };
  }

  // A row as recorded from `entry`, last seen at `lastSeenAt`.
  function rowOf(data: {
    entry: DataStoreAccessEntry;
    dataStoreId?: ObjectID | undefined;
    lastSeenAt?: Date | undefined;
    isSeenInTraces?: boolean | undefined;
  }): DataStoreAccess {
    const row: DataStoreAccess = new DataStoreAccess(ObjectID.generate());
    row.dataStoreId = data.dataStoreId || STORE_ID;
    row.accessKey = getDataStoreAccessKey(data.entry);
    row.lastSeenAt = data.lastSeenAt || NOW;

    if (data.isSeenInTraces) {
      row.isSeenInTraces = true;
    }

    for (const [column, value] of Object.entries(
      getAccessColumns(data.entry),
    )) {
      row.setColumnValue(column, value);
    }

    return row;
  }

  function plan(
    access: Array<DataStoreAccessEntry>,
    current: Array<DataStoreAccess>,
  ): AccessWrites {
    return planAccessWrites({
      projectId: PROJECT_ID,
      stores: [
        {
          dataStoreId: STORE_ID,
          read: {
            identity: {
              kind: DataStoreKind.AwsS3Bucket,
              name: "customer-exports",
              providerResourceId: "arn:aws:s3:::customer-exports",
              accountNumber: "123456789012",
            },
            posture: { readAt: NOW.toISOString() },
            access,
          },
        },
      ],
      current,
      now: NOW,
      notSeenSince: NOT_SEEN_SINCE,
    });
  }

  test("an unchanged entry seen lately needs nothing; one not seen for half a day is only marked seen", () => {
    const fresh: DataStoreAccess = rowOf({ entry: entryOf("fresh") });
    const stale: DataStoreAccess = rowOf({
      entry: entryOf("stale"),
      lastSeenAt: new Date(NOT_SEEN_SINCE.getTime() - 1),
    });
    const never: DataStoreAccess = rowOf({ entry: entryOf("never") });
    delete never.lastSeenAt;

    expect(
      plan(
        [entryOf("fresh"), entryOf("stale"), entryOf("never")],
        [fresh, stale, never],
      ),
    ).toEqual({
      updates: [],
      creates: [],
      seen: [stale.id, never.id],
      revoked: [],
    });
  });

  test("a changed entry is updated with what changed and when it was seen; a new one is made", () => {
    const changed: DataStoreAccess = rowOf({ entry: entryOf("changed") });
    const writes: AccessWrites = plan(
      [
        entryOf("changed", {
          isPublic: true,
          lastUsedAt: new Date("2026-10-27T11:00:00.000Z"),
        }),
        entryOf("new", { principalName: "New role" }),
      ],
      [changed],
    );

    expect(writes.updates).toEqual([
      {
        id: changed.id,
        columns: {
          isPublic: true,
          lastUsedAt: new Date("2026-10-27T11:00:00.000Z"),
          lastSeenAt: NOW,
        },
      },
    ]);
    expect(writes.creates).toHaveLength(1);
    expect(writes.creates[0]!.projectId).toEqual(PROJECT_ID);
    expect(writes.creates[0]!.dataStoreId).toEqual(STORE_ID);
    expect(writes.creates[0]!.accessKey).toBe("new|Read|Bucket policy");
    expect(writes.creates[0]!.principalName).toBe("New role");
    expect(writes.creates[0]!.firstSeenAt).toEqual(NOW);
    expect(writes.creates[0]!.lastSeenAt).toEqual(NOW);
    expect(writes.creates[0]!.isUnused).toBe(false);
    expect(writes.seen).toEqual([]);
    expect(writes.revoked).toEqual([]);
  });

  test("a grant the read no longer reports is revoked, unless traces saw it; another store's entries are left alone", () => {
    const revoked: DataStoreAccess = rowOf({ entry: entryOf("revoked") });
    const traced: DataStoreAccess = rowOf({
      entry: entryOf("traced"),
      isSeenInTraces: true,
    });
    const elsewhere: DataStoreAccess = rowOf({
      entry: entryOf("elsewhere"),
      dataStoreId: OTHER_STORE_ID,
    });

    expect(plan([], [revoked, traced, elsewhere])).toEqual({
      updates: [],
      creates: [],
      seen: [],
      revoked: [revoked.id],
    });
  });

  test("at most MAX_ACCESS_ENTRIES_PER_STORE of a store's entries are recorded", () => {
    const access: Array<DataStoreAccessEntry> = Array.from(
      { length: MAX_ACCESS_ENTRIES_PER_STORE + 5 },
      (_: unknown, index: number): DataStoreAccessEntry => {
        return entryOf(`role-${index}`);
      },
    );

    expect(plan(access, []).creates).toHaveLength(MAX_ACCESS_ENTRIES_PER_STORE);
  });
});
