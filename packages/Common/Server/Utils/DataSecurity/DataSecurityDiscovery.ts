import CloudAccount from "../../../Models/DatabaseModels/CloudAccount";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import DatabaseServer from "../../../Models/DatabaseModels/DatabaseServer";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import DataStoreAccess from "../../../Models/DatabaseModels/DataStoreAccess";
import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import CloudAccountService from "../../Services/CloudAccountService";
import CloudResourceService from "../../Services/CloudResourceService";
import DatabaseServerService from "../../Services/DatabaseServerService";
import DataStoreAccessService from "../../Services/DataStoreAccessService";
import DataStoreService from "../../Services/DataStoreService";
import InventoryItemService from "../../Services/InventoryItemService";
import {
  CloudDataSecurityReadResult,
  CloudDataStoreRead,
} from "./Cloud/DataSecurityCloudTypes";
import { queueDataSecurityEvaluation } from "./DataSecurityJobs";
import DeclaredDataStores from "./DeclaredDataStores";
import DataSecurityIssueAlerts, {
  ClosedDataSecurityIssue,
} from "./DataSecurityIssueAlerts";
import DataSecurityIssueReconciler from "./DataSecurityIssueReconciler";
import {
  getChangedColumns,
  isSamePostureFacts,
  isSeenSince,
} from "./RowChanges";
import logger from "../Logger";
import QueryHelper from "../../Types/Database/QueryHelper";
import Select from "../../Types/Database/Select";
import Includes from "../../../Types/BaseDatabase/Includes";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import EntityType from "../../../Types/Telemetry/EntityType";
import {
  DataStoreAccessEntry,
  getDataStoreAccessKey,
} from "../../../Types/DataSecurity/DataStoreAccess";
import DataStoreEnvironment, {
  inferDataStoreEnvironment,
} from "../../../Types/DataSecurity/DataStoreEnvironment";
import {
  DATA_STORE_KINDS,
  DATABASE_ENGINE_STORE_KINDS,
  DECLARED_DATA_STORE_KINDS,
  DataStoreKind,
  DataStoreKindInfo,
  DataStoreProvider,
  getDataStoreKindForCloudResourceType,
  getDataStoreKindInfo,
  TELEMETRY_DATA_STORE_KINDS,
} from "../../../Types/DataSecurity/DataStoreKind";
import {
  cloudDataStoreKey,
  databaseServerDataStoreKey,
  telemetryDataStoreKey,
  tracedDatabaseDataStoreKey,
} from "../../../Types/DataSecurity/DataStoreKey";
import { DataStorePostureFacts } from "../../../Types/DataSecurity/DataStorePosture";
import { SWEEP_STORE_SOURCES } from "./DataStoreSources";

/*
 * FINDING EVERY DATA STORE A PROJECT HAS, WITHOUT ANYONE ADDING ONE.
 *
 * A store comes from wherever OneUptime already knows of it:
 *
 *  - Cloud inventory: every CloudResource of a kind that holds data (an
 *    RDS instance, a storage account, a Cloud SQL instance), with the few
 *    safe properties inventory keeps, which already say whether an RDS
 *    instance is encrypted or public before the data-security read runs.
 *  - The Database product: every monitored database server.
 *  - The service map: a database services talk to that neither of the
 *    above covers - shadow data, found from the traffic to it.
 *  - The cloud data-security reads (recordCloudReads): stores inventory
 *    does not list, S3 buckets and BigQuery datasets among them.
 *  - Telemetry scans (ensureTelemetryStore): a service's logs, traces,
 *    exceptions, replays, AI conversations and metrics.
 *  - OneUptime itself (DeclaredDataStores): the security events, network
 *    flows and address vault it keeps for the project, declared from what
 *    the project holds, never scanned (#10398).
 *
 * Every source builds the same key for the same store (DataStoreKey.ts),
 * so a store found twice is one row. A store whose source is gone is
 * archived with its history, never deleted.
 */

// The most stores one discovery makes, and one cloud read records.
const MAX_DISCOVERED: number = 10000;

// The most rows of a source one read of it holds: the whole source is read, a page at a time.
const SOURCE_PAGE_SIZE: number = LIMIT_MAX;

/*
 * How often a store found again exactly as its row says is marked seen:
 * once an hour, as a declared store is (DECLARED_STORE_SEEN_REFRESH_IN_MS),
 * rather than on every quarter-hour sweep (#12346).
 */
export const STORE_SEEN_REFRESH_IN_MS: number = 60 * 60 * 1000;

/*
 * How often an access entry a cloud read reports again exactly as its row
 * says is marked seen: twice a day, rather than on every read (#12363).
 */
export const ACCESS_SEEN_REFRESH_IN_MS: number = 12 * 60 * 60 * 1000;

// The most access entries of one store a read records.
export const MAX_ACCESS_ENTRIES_PER_STORE: number = 1000;

// The most stores whose access entries are read and written together.
export const ACCESS_STORES_PER_BATCH: number = 100;

// The most access entries one statement reads.
export const ACCESS_READ_PAGE_SIZE: number = 5000;

// The most revoked access entries one delete removes.
export const ACCESS_REVOKE_BATCH_SIZE: number = 1000;

// The most stores one statement looks up by key.
const STORE_KEYS_PER_LOOKUP: number = 1000;

// How a store a cloud read found first says so.
const CLOUD_READ_SOURCE: string = "Cloud read";

/*
 * The kinds whose posture inventory's own properties say
 * (postureFromInventory): only their resources' properties are read.
 */
export const INVENTORY_POSTURE_KINDS: ReadonlyArray<DataStoreKind> = [
  DataStoreKind.AwsRdsInstance,
  DataStoreKind.AwsRdsCluster,
  DataStoreKind.AwsDynamoDbTable,
];

// The cloud inventory types Data Security reads as stores.
const DATA_STORE_CLOUD_TYPES: Array<string> = DATA_STORE_KINDS.map(
  (info: DataStoreKindInfo) => {
    return info.cloudResourceType;
  },
).filter((type: string | undefined): type is string => {
  return Boolean(type);
});

// The same, split by whether their properties say a posture.
const INVENTORY_POSTURE_CLOUD_TYPES: Array<string> =
  DATA_STORE_CLOUD_TYPES.filter((type: string): boolean => {
    const kind: DataStoreKind | undefined =
      getDataStoreKindForCloudResourceType(type);

    return Boolean(kind && INVENTORY_POSTURE_KINDS.includes(kind));
  });

const OTHER_DATA_STORE_CLOUD_TYPES: Array<string> =
  DATA_STORE_CLOUD_TYPES.filter((type: string): boolean => {
    return !INVENTORY_POSTURE_CLOUD_TYPES.includes(type);
  });

/*
 * A store's columns discovery and the cloud reads compare with what they
 * found, and the few that say how to treat it.
 */
const STORE_COMPARE_SELECT: Select<DataStore> = {
  _id: true,
  storeKey: true,
  kind: true,
  discoveredFrom: true,
  isArchived: true,
  name: true,
  environment: true,
  posture: true,
  configurationReadAt: true,
  lastSeenAt: true,
  cloudResourceId: true,
  providerResourceId: true,
  cloudAccountNumber: true,
  region: true,
  cloudTags: true,
  cloudConnectionId: true,
  cloudAccountId: true,
  databaseServerId: true,
  sizeInBytes: true,
  objectCount: true,
  lastActivityAt: true,
};

/*
 * An access entry's columns a read compares with what it found, and the
 * traces' entries with what the service map shows (DataSecurityTracedAccess).
 */
export const ACCESS_COMPARE_SELECT: Select<DataStoreAccess> = {
  _id: true,
  dataStoreId: true,
  accessKey: true,
  isSeenInTraces: true,
  principal: true,
  principalName: true,
  principalType: true,
  accessLevel: true,
  grantedVia: true,
  isExternal: true,
  isPublic: true,
  lastUsedAt: true,
  isUnused: true,
  lastSeenAt: true,
};

export interface DiscoveredStore {
  storeKey: string;
  name: string;
  kind: DataStoreKind;
  discoveredFrom: string;
  columns: JSONObject;
}

// A store a cloud read found, with its row.
export interface CloudReadOfStore {
  dataStoreId: ObjectID;
  read: CloudDataStoreRead;
}

function booleanOf(value: unknown): boolean | null | undefined {
  if (value === undefined) {
    return undefined;
  }

  if (typeof value === "boolean") {
    return value;
  }

  if (value === "true") {
    return true;
  }

  if (value === "false") {
    return false;
  }

  return null;
}

/*
 * What inventory's own properties already say about a store's posture:
 * RDS keeps StorageEncrypted, PubliclyAccessible, DeletionProtection and
 * BackupRetentionPeriod; DynamoDB its point-in-time recovery and deletion
 * protection flags. The data-security read replaces these with the full
 * picture once it runs.
 */
export function postureFromInventory(
  kind: DataStoreKind,
  properties: JSONObject | undefined,
  inventoriedAt: Date | undefined,
): DataStorePostureFacts | null {
  if (!properties || !inventoriedAt) {
    return null;
  }

  if (
    kind === DataStoreKind.AwsRdsInstance ||
    kind === DataStoreKind.AwsRdsCluster
  ) {
    const retention: number = Number(properties["BackupRetentionPeriod"]);

    return {
      readAt: inventoriedAt.toISOString(),
      encryptedAtRest: booleanOf(properties["StorageEncrypted"]),
      publicNetworkAccess: booleanOf(properties["PubliclyAccessible"]),
      deletionProtection: booleanOf(properties["DeletionProtection"]),
      backupRetentionDays: Number.isFinite(retention) ? retention : null,
      backupsEnabled: Number.isFinite(retention) ? retention > 0 : null,
    };
  }

  if (kind === DataStoreKind.AwsDynamoDbTable) {
    return {
      readAt: inventoriedAt.toISOString(),
      encryptedAtRest: true,
      pointInTimeRecovery: booleanOf(
        properties[
          "PointInTimeRecoverySpecification.PointInTimeRecoveryEnabled"
        ],
      ),
      deletionProtection: booleanOf(properties["DeletionProtectionEnabled"]),
    };
  }

  return null;
}

/*
 * What a store's row needs written to say what a source found of it now:
 * the columns that differ (RowChanges), if any. What only says when the
 * store was read - configurationReadAt - is written beside a change, and
 * otherwise by the caller's bulk statement.
 *
 * A person's own settings are kept: an environment once known stays. A
 * posture is compared by its facts, whenever each was read. Inventory's
 * posture says less than a read's (postureFromInventory): it fills a store
 * no read has reached, and follows inventory while none has - never
 * replacing a read's, or a scan's, fuller one.
 */
export interface StoreChanges {
  // The columns to write: empty when the row already says it all.
  changed: JSONObject;
  isPostureChanged: boolean;
}

export function getStoreChanges(data: {
  store: DiscoveredStore;
  existing: DataStore;
}): StoreChanges {
  const { store, existing } = data;
  const wanted: JSONObject = {
    ...store.columns,
    name: store.name.slice(0, 500) || store.kind,
  };
  const isFullPosture: boolean = wanted["postureIsFull"] === true;

  delete wanted["postureIsFull"];
  delete wanted["configurationReadAt"];

  // An environment once known - set by a person, or read before - stays.
  if (
    existing.environment &&
    existing.environment !== DataStoreEnvironment.Unknown
  ) {
    delete wanted["environment"];
  }

  // Inventory's posture never replaces a fuller one, a read's or a scan's.
  if (
    !isFullPosture &&
    existing.posture &&
    (existing.configurationReadAt ||
      existing.discoveredFrom === CLOUD_READ_SOURCE)
  ) {
    delete wanted["posture"];
  }

  const changed: JSONObject = getChangedColumns({
    wanted,
    row: existing,
    compare: { posture: isSamePostureFacts },
  });

  return { changed, isPostureChanged: changed["posture"] !== undefined };
}

/*
 * One entry per grant: a read that names the same principal, level and
 * grant twice records it once - public or external if either says so,
 * unused only if both do, last used when either was last.
 */
export function mergeAccessEntries(
  entries: ReadonlyArray<DataStoreAccessEntry>,
): Map<string, DataStoreAccessEntry> {
  const merged: Map<string, DataStoreAccessEntry> = new Map();

  for (const entry of entries) {
    const accessKey: string = getDataStoreAccessKey(entry);
    const seen: DataStoreAccessEntry | undefined = merged.get(accessKey);

    if (!seen) {
      merged.set(accessKey, { ...entry });
      continue;
    }

    const lastUsedAt: Date | undefined =
      seen.lastUsedAt && entry.lastUsedAt
        ? new Date(
            Math.max(
              new Date(seen.lastUsedAt).getTime(),
              new Date(entry.lastUsedAt).getTime(),
            ),
          )
        : seen.lastUsedAt || entry.lastUsedAt;

    merged.set(accessKey, {
      ...seen,
      principalName: seen.principalName || entry.principalName,
      isExternal: Boolean(seen.isExternal || entry.isExternal),
      isPublic: Boolean(seen.isPublic || entry.isPublic),
      isUnused: seen.isUnused === true && entry.isUnused === true,
      lastUsedAt,
    });
  }

  return merged;
}

// The columns an access entry's row holds, as a read reports the entry.
export function getAccessColumns(entry: DataStoreAccessEntry): JSONObject {
  const columns: JSONObject = {
    principal: entry.principal.slice(0, 500),
    principalType: entry.principalType,
    accessLevel: entry.accessLevel,
    grantedVia: entry.grantedVia.slice(0, 500),
    isExternal: entry.isExternal,
    isPublic: entry.isPublic,
    // Unknown is not unused: an entry the reader could not judge is not.
    isUnused: entry.isUnused === true,
  };

  if (entry.principalName) {
    columns["principalName"] = entry.principalName.slice(0, 500);
  }

  if (entry.lastUsedAt) {
    columns["lastUsedAt"] = entry.lastUsedAt;
  }

  return columns;
}

// What a batch of stores' access entries need written.
export interface AccessWrites {
  // Rows whose columns changed: those columns, and lastSeenAt.
  updates: Array<{ id: ObjectID; columns: JSONObject }>;
  creates: Array<DataStoreAccess>;
  // Rows read again exactly as they are, and not marked seen lately.
  seen: Array<ObjectID>;
  // Grants the cloud no longer reports.
  revoked: Array<ObjectID>;
}

/*
 * The writes that make a batch of stores' access entries say what a read
 * found, worked out from their rows: a changed entry updated, a new one
 * made, a grant the cloud no longer reports removed - but an entry traces
 * saw stays, traces being its source (DataSecurityTracedAccess) - and an
 * unchanged one only marked seen, when it was not lately.
 */
export function planAccessWrites(data: {
  projectId: ObjectID;
  stores: ReadonlyArray<CloudReadOfStore>;
  current: ReadonlyArray<DataStoreAccess>;
  now: Date;
  notSeenSince: Date;
}): AccessWrites {
  const writes: AccessWrites = {
    updates: [],
    creates: [],
    seen: [],
    revoked: [],
  };
  const currentByStore: Map<string, Map<string, DataStoreAccess>> = new Map();

  for (const row of data.current) {
    const storeId: string = row.dataStoreId?.toString() || "";
    const byKey: Map<string, DataStoreAccess> =
      currentByStore.get(storeId) || new Map();

    byKey.set(row.accessKey || "", row);
    currentByStore.set(storeId, byKey);
  }

  for (const { dataStoreId, read } of data.stores) {
    const current: Map<string, DataStoreAccess> =
      currentByStore.get(dataStoreId.toString()) || new Map();
    const wanted: Map<string, DataStoreAccessEntry> = mergeAccessEntries(
      read.access.slice(0, MAX_ACCESS_ENTRIES_PER_STORE),
    );

    for (const [accessKey, entry] of wanted) {
      const columns: JSONObject = getAccessColumns(entry);
      const row: DataStoreAccess | undefined = current.get(accessKey);

      if (row?.id) {
        const changed: JSONObject = getChangedColumns({
          wanted: columns,
          row,
        });

        if (Object.keys(changed).length > 0) {
          writes.updates.push({
            id: row.id,
            columns: { ...changed, lastSeenAt: data.now },
          });
        } else if (!isSeenSince(row.lastSeenAt, data.notSeenSince)) {
          writes.seen.push(row.id);
        }

        continue;
      }

      const access: DataStoreAccess = new DataStoreAccess();
      access.projectId = data.projectId;
      access.dataStoreId = dataStoreId;
      access.accessKey = accessKey;
      access.firstSeenAt = data.now;
      access.lastSeenAt = data.now;

      for (const [column, value] of Object.entries(columns)) {
        access.setColumnValue(column, value);
      }

      writes.creates.push(access);
    }

    for (const [accessKey, row] of current) {
      if (row.id && !wanted.has(accessKey) && !row.isSeenInTraces) {
        writes.revoked.push(row.id);
      }
    }
  }

  return writes;
}

// What one store's row says after it was recorded.
interface RecordedStore {
  dataStoreId: ObjectID;
  isCreated: boolean;
  // Nothing about it changed: it was only seen again.
  isUnchanged: boolean;
  isPostureChanged: boolean;
  isRestored: boolean;
}

export default class DataSecurityDiscovery {
  public static async discoverProject(projectId: ObjectID): Promise<number> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const discovered: Array<DiscoveredStore> = [
      ...(await this.fromCloudInventory(projectId, now)),
      ...(await this.fromDatabaseServers(projectId)),
    ];

    const existing: Map<string, DataStore> = await this.readExisting(projectId);
    const covered: Set<string> = new Set(
      discovered.map((store: DiscoveredStore) => {
        return store.storeKey;
      }),
    );

    // Databases seen only in traffic: the shadow data no source lists.
    for (const traced of await this.fromServiceMap(projectId, existing)) {
      if (!covered.has(traced.storeKey)) {
        discovered.push(traced);
        covered.add(traced.storeKey);
      }
    }

    let created: number = 0;
    let isEvaluationDue: boolean = false;
    // Stores found exactly as their rows say, not marked seen in the last hour.
    const seen: Array<ObjectID> = [];
    const notSeenSince: Date = new Date(
      now.getTime() - STORE_SEEN_REFRESH_IN_MS,
    );

    for (const store of discovered) {
      const row: DataStore | undefined = existing.get(store.storeKey);

      // A run makes at most MAX_DISCOVERED stores; the next makes the rest.
      if (!row?.id && created >= MAX_DISCOVERED) {
        continue;
      }

      try {
        const recorded: RecordedStore = await this.upsert(
          projectId,
          store,
          row,
          now,
        );

        if (recorded.isCreated) {
          created++;
        }

        if (recorded.isPostureChanged || recorded.isRestored) {
          isEvaluationDue = true;
        }

        if (
          recorded.isUnchanged &&
          !isSeenSince(row?.lastSeenAt, notSeenSince)
        ) {
          seen.push(recorded.dataStoreId);
        }
      } catch (error) {
        logger.error(`DataSecurity: could not record store ${store.storeKey}:`);
        logger.error(error);
      }
    }

    try {
      await DataStoreService.markSeen({
        projectId,
        dataStoreIds: seen,
        seenAt: now,
        notSeenSince,
      });
    } catch (error) {
      logger.error(
        `DataSecurity: could not mark the stores of project ${projectId.toString()} seen:`,
      );
      logger.error(error);
    }

    await this.archiveGone(projectId, existing, covered);

    /*
     * The stores OneUptime keeps for the project's security - its security
     * events, network flows and address vault - declared, never scanned
     * (#10398). Nothing evaluates them, so they queue no evaluation.
     */
    await DeclaredDataStores.declareProject(projectId, { now });

    // A new store, a posture that moved or a store back: its checks run again.
    if (created > 0 || isEvaluationDue) {
      await queueDataSecurityEvaluation(projectId);
    }

    return created;
  }

  /*
   * Every store discovery keeps in step with a source, by its key: all of
   * them, a page at a time - never only the newest, so a project's oldest
   * stores are still matched, refreshed and archived (#12346). A service's
   * telemetry stores and OneUptime's declared ones are left out: no sweep
   * finds them, and they would only crowd the rest.
   */
  private static async readExisting(
    projectId: ObjectID,
  ): Promise<Map<string, DataStore>> {
    const existing: Map<string, DataStore> = new Map();

    await DataStoreService.forEachBatchByKeyset({
      query: {
        projectId,
        kind: QueryHelper.notIn([
          ...TELEMETRY_DATA_STORE_KINDS,
          ...DECLARED_DATA_STORE_KINDS,
        ]),
      },
      select: STORE_COMPARE_SELECT,
      batchSize: SOURCE_PAGE_SIZE,
      props: { isRoot: true },
      onBatch: (rows: Array<DataStore>): void => {
        for (const row of rows) {
          existing.set(row.storeKey || "", row);
        }
      },
    });

    return existing;
  }

  // The project's stores of these keys, by key: a thousand keys a statement.
  private static async readStoresByKey(
    projectId: ObjectID,
    storeKeys: Array<string>,
  ): Promise<Map<string, DataStore>> {
    const stores: Map<string, DataStore> = new Map();

    for (
      let start: number = 0;
      start < storeKeys.length;
      start += STORE_KEYS_PER_LOOKUP
    ) {
      const keys: Array<string> = storeKeys.slice(
        start,
        start + STORE_KEYS_PER_LOOKUP,
      );
      const rows: Array<DataStore> = await DataStoreService.findBy({
        query: { projectId, storeKey: new Includes(keys) },
        select: STORE_COMPARE_SELECT,
        skip: 0,
        limit: keys.length,
        props: { isRoot: true },
      });

      for (const row of rows) {
        stores.set(row.storeKey || "", row);
      }
    }

    return stores;
  }

  /*
   * Creates a store, or brings an existing one up to date: only the columns
   * that changed are written (getStoreChanges), with lastSeenAt; a store
   * found exactly as its row says is not written at all, and its caller
   * marks it seen in bulk (#12346, #12363). A person's own settings -
   * environment, sensitivity, public by design, owners - are never
   * overwritten. An archived store found again is restored.
   */
  private static async upsert(
    projectId: ObjectID,
    store: DiscoveredStore,
    existing: DataStore | undefined,
    now: Date,
  ): Promise<RecordedStore> {
    if (existing?.id) {
      const changes: StoreChanges = getStoreChanges({ store, existing });
      const wasArchived: boolean = Boolean(existing.isArchived);

      if (Object.keys(changes.changed).length === 0 && !wasArchived) {
        return {
          dataStoreId: existing.id,
          isCreated: false,
          isUnchanged: true,
          isPostureChanged: false,
          isRestored: false,
        };
      }

      const columns: JSONObject = { ...changes.changed, lastSeenAt: now };

      // A read's posture is written whole, read when its configuration was.
      if (store.columns["configurationReadAt"]) {
        columns["configurationReadAt"] = store.columns["configurationReadAt"];

        if (store.columns["posture"]) {
          columns["posture"] = store.columns["posture"];
        }
      }

      if (wasArchived) {
        columns["isArchived"] = false;
      }

      await DataStoreService.updateColumnsByIdWithoutHooks({
        id: existing.id,
        data: columns as never,
      });

      // Found again: the store's Timeline says it is back.
      if (wasArchived) {
        await DataStoreService.writeRestoredFeed({
          projectId: projectId,
          dataStoreId: existing.id,
        }).catch((error: Error) => {
          logger.error(error);
        });
      }

      return {
        dataStoreId: existing.id,
        isCreated: false,
        isUnchanged: false,
        isPostureChanged: changes.isPostureChanged,
        isRestored: wasArchived,
      };
    }

    const info: DataStoreKindInfo | undefined = getDataStoreKindInfo(
      store.kind,
    );
    const row: DataStore = new DataStore();
    row.projectId = projectId;
    row.storeKey = store.storeKey;
    row.name = store.name.slice(0, 500) || store.kind;
    row.kind = store.kind;

    if (info) {
      row.provider = info.provider;
      row.family = info.family;
    }

    row.discoveredFrom = store.discoveredFrom;
    row.firstSeenAt = now;
    row.lastSeenAt = now;
    row.nextContentScanAt = now;

    const columns: JSONObject = { ...store.columns, name: row.name };
    delete columns["postureIsFull"];

    for (const [column, value] of Object.entries(columns)) {
      row.setColumnValue(column, value);
    }

    const created: DataStore = await DataStoreService.create({
      data: row,
      props: { isRoot: true },
    });

    if (!created.id) {
      throw new Error(`The store ${store.storeKey} was made without an id.`);
    }

    return {
      dataStoreId: created.id,
      isCreated: true,
      isUnchanged: false,
      isPostureChanged: false,
      isRestored: false,
    };
  }

  /*
   * An archived store's open issues are resolved, and their alerts with
   * them (DataSecurityIssueReconciler, DataSecurityIssueAlerts). Best
   * effort: the store is archived whatever its issues do.
   */
  private static async resolveIssuesOf(
    projectId: ObjectID,
    dataStoreId: ObjectID,
  ): Promise<void> {
    try {
      const closed: Array<ClosedDataSecurityIssue> =
        await DataSecurityIssueReconciler.resolveIssuesOfArchivedStore({
          projectId,
          dataStoreId,
        });

      await DataSecurityIssueAlerts.resolveForClosedIssues({
        projectId,
        issues: closed,
      });
    } catch (error) {
      logger.error(
        `DataSecurity: could not resolve the issues of archived store ${dataStoreId.toString()}:`,
      );
      logger.error(error);
    }
  }

  private static async archiveGone(
    projectId: ObjectID,
    existing: Map<string, DataStore>,
    covered: Set<string>,
  ): Promise<void> {
    for (const [storeKey, store] of existing) {
      // Where a store a sweep found comes from: gone from there, it is archived.
      const discoveredBySweep: boolean = SWEEP_STORE_SOURCES.includes(
        store.discoveredFrom || "",
      );

      if (
        store.id &&
        discoveredBySweep &&
        !store.isArchived &&
        !covered.has(storeKey)
      ) {
        // Its issues go with it, so it has none open, and no risk.
        await DataStoreService.updateColumnsByIdWithoutHooks({
          id: store.id,
          data: {
            isArchived: true,
            openIssueCount: 0,
            highestIssueSeverity: null,
            riskScore: 0,
          } as never,
        });

        // Its Timeline says why it left the everyday lists.
        await DataStoreService.writeArchivedFeed({
          projectId: projectId,
          dataStoreId: store.id,
          discoveredFrom: store.discoveredFrom,
        }).catch((error: Error) => {
          logger.error(error);
        });

        await this.resolveIssuesOf(projectId, store.id);
      }
    }
  }

  /*
   * Every data-store resource of the project's cloud inventory, a page at a
   * time: never only the newest, so none is taken for gone and archived. A
   * resource's properties are read only for the kinds whose posture they
   * say (postureFromInventory): the rest's are never loaded.
   */
  private static async fromCloudInventory(
    projectId: ObjectID,
    now: Date,
  ): Promise<Array<DiscoveredStore>> {
    const accounts: Map<string, ObjectID> = await this.accountIds(projectId);
    const stores: Array<DiscoveredStore> = [];
    const select: Select<CloudResource> = {
      _id: true,
      name: true,
      cloudProvider: true,
      cloudRegion: true,
      cloudAccountId: true,
      cloudResourceType: true,
      providerResourceId: true,
      resourceIdentifier: true,
      cloudTags: true,
      cloudConnectionId: true,
      inventoriedAt: true,
    };

    for (const pass of [
      { types: INVENTORY_POSTURE_CLOUD_TYPES, withProperties: true },
      { types: OTHER_DATA_STORE_CLOUD_TYPES, withProperties: false },
    ]) {
      if (pass.types.length === 0) {
        continue;
      }

      await CloudResourceService.forEachBatchByKeyset({
        query: {
          projectId,
          isArchived: false,
          cloudResourceType: new Includes(pass.types),
        },
        select: pass.withProperties
          ? { ...select, cloudProperties: true }
          : select,
        batchSize: SOURCE_PAGE_SIZE,
        props: { isRoot: true },
        onBatch: (resources: Array<CloudResource>): void => {
          for (const resource of resources) {
            const store: DiscoveredStore | null = this.storeOfResource(
              resource,
              accounts,
              now,
            );

            if (store) {
              stores.push(store);
            }
          }
        },
      });
    }

    return stores;
  }

  // The store a data-store resource of the cloud inventory is.
  private static storeOfResource(
    resource: CloudResource,
    accounts: Map<string, ObjectID>,
    now: Date,
  ): DiscoveredStore | null {
    const kind: DataStoreKind | undefined =
      getDataStoreKindForCloudResourceType(resource.cloudResourceType || "");
    const providerResourceId: string =
      resource.providerResourceId || resource.resourceIdentifier || "";

    if (!kind || !providerResourceId || !resource.cloudProvider) {
      return null;
    }

    const tags: Record<string, string> =
      (resource.cloudTags as Record<string, string> | undefined) || {};
    const name: string = resource.name || providerResourceId;
    const columns: JSONObject = {
      name,
      cloudResourceId: resource.id!,
      providerResourceId: providerResourceId.slice(0, 500),
      cloudAccountNumber: (resource.cloudAccountId || "").slice(0, 100),
      region: (resource.cloudRegion || "").slice(0, 100),
      cloudTags: tags,
      environment: inferDataStoreEnvironment(name, tags),
    };

    if (resource.cloudConnectionId) {
      columns["cloudConnectionId"] = resource.cloudConnectionId;
    }

    const accountId: ObjectID | undefined = accounts.get(
      `${resource.cloudProvider}|${resource.cloudAccountId || ""}`,
    );

    if (accountId) {
      columns["cloudAccountId"] = accountId;
    }

    const posture: DataStorePostureFacts | null = postureFromInventory(
      kind,
      resource.cloudProperties as JSONObject | undefined,
      resource.inventoriedAt || now,
    );

    if (posture) {
      columns["posture"] = posture as unknown as JSONObject;
    }

    return {
      storeKey: cloudDataStoreKey({
        provider: resource.cloudProvider,
        kind,
        providerResourceId,
      }),
      name,
      kind,
      discoveredFrom: "Cloud inventory",
      columns,
    };
  }

  private static async accountIds(
    projectId: ObjectID,
  ): Promise<Map<string, ObjectID>> {
    const accounts: Array<CloudAccount> = await CloudAccountService.findBy({
      query: { projectId },
      select: { _id: true, provider: true, accountId: true },
      skip: 0,
      limit: 5000,
      props: { isRoot: true },
    });

    return new Map(
      accounts
        .filter((account: CloudAccount) => {
          return Boolean(account.id);
        })
        .map((account: CloudAccount): [string, ObjectID] => {
          return [
            `${account.provider}|${account.accountId || ""}`,
            account.id!,
          ];
        }),
    );
  }

  // Every database server of the Database product, a page at a time.
  private static async fromDatabaseServers(
    projectId: ObjectID,
  ): Promise<Array<DiscoveredStore>> {
    const stores: Array<DiscoveredStore> = [];

    await DatabaseServerService.forEachBatchByKeyset({
      query: { projectId },
      select: { _id: true, name: true, dbSystem: true, serverAddress: true },
      batchSize: SOURCE_PAGE_SIZE,
      props: { isRoot: true },
      onBatch: (servers: Array<DatabaseServer>): void => {
        for (const server of servers) {
          const kind: DataStoreKind | undefined =
            DATABASE_ENGINE_STORE_KINDS[(server.dbSystem || "").toLowerCase()];

          if (!kind || !server.id) {
            continue;
          }

          const name: string = server.name || server.serverAddress || kind;

          stores.push({
            storeKey: databaseServerDataStoreKey(server.id.toString()),
            name,
            kind,
            discoveredFrom: "Database product",
            columns: {
              name,
              databaseServerId: server.id,
              environment: inferDataStoreEnvironment(name, {}),
            },
          });
        }
      },
    });

    return stores;
  }

  /*
   * Databases on the service map that no other source covers, keyed by
   * engine, address and database name as the map names them.
   */
  private static async fromServiceMap(
    projectId: ObjectID,
    existing: Map<string, DataStore>,
  ): Promise<Array<DiscoveredStore>> {
    // Every node, a page at a time: one past the first page is no less on the map.
    const nodes: Array<InventoryItem> = [];

    await InventoryItemService.forEachBatchByKeyset({
      query: { projectId, entityType: EntityType.Database, isArchived: false },
      select: { identifyingAttributes: true, displayName: true },
      batchSize: SOURCE_PAGE_SIZE,
      props: { isRoot: true },
      onBatch: (page: Array<InventoryItem>): void => {
        nodes.push(...page);
      },
    });

    // Names other sources gave: a store the map found is the node itself, not another source.
    const knownNames: Set<string> = new Set(
      [...existing.values()]
        .filter((store: DataStore) => {
          return store.discoveredFrom !== "Service map";
        })
        .map((store: DataStore) => {
          return (store.name || "").toLowerCase();
        }),
    );
    const stores: Array<DiscoveredStore> = [];

    for (const node of nodes) {
      const attributes: JSONObject =
        (node.identifyingAttributes as JSONObject | undefined) || {};
      const system: string = String(attributes["db.system.name"] || "");
      const address: string = String(attributes["server.address"] || "");
      const namespace: string | undefined = attributes["db.namespace"]
        ? String(attributes["db.namespace"])
        : undefined;
      const kind: DataStoreKind | undefined =
        DATABASE_ENGINE_STORE_KINDS[system.toLowerCase()];

      if (!kind || !address) {
        continue;
      }

      const name: string = namespace ? `${namespace} on ${address}` : address;

      // A store another source already names this way is that store.
      if (knownNames.has(address.toLowerCase())) {
        continue;
      }

      stores.push({
        storeKey: tracedDatabaseDataStoreKey({ system, address, namespace }),
        name,
        kind,
        discoveredFrom: "Service map",
        columns: {
          name,
          environment: inferDataStoreEnvironment(name, {}),
        },
      });
    }

    return stores;
  }

  /*
   * What a cloud connection's data-security read found: each store's
   * posture, tags, size and access, written onto its row (made if
   * inventory never listed it), with its access entries replaced.
   *
   * Written as changes, in bulk (#12363): the read's stores are looked up
   * by key, a thousand a statement; a store whose facts are the ones its row
   * holds is only stamped as read, its posture's readAt with it, in one
   * statement per thousand; and its access entries are compared a hundred
   * stores at a time (syncAccess). A read that found nothing new writes
   * only when it was read.
   */
  public static async recordCloudReads(data: {
    projectId: ObjectID;
    cloudConnectionId: ObjectID;
    provider: DataStoreProvider;
    result: CloudDataSecurityReadResult;
  }): Promise<number> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const accounts: Map<string, ObjectID> = await this.accountIds(
      data.projectId,
    );

    // One reading of each store: a store a read lists twice is recorded as last listed.
    const reads: Map<
      string,
      { store: DiscoveredStore; read: CloudDataStoreRead }
    > = new Map();

    for (const read of data.result.stores.slice(0, MAX_DISCOVERED)) {
      try {
        const store: DiscoveredStore = this.storeOfRead({
          read,
          provider: data.provider,
          cloudConnectionId: data.cloudConnectionId,
          accounts,
          now,
        });

        reads.delete(store.storeKey);
        reads.set(store.storeKey, { store, read });
      } catch (error) {
        logger.error(
          `DataSecurity: could not record the read of ${read.identity?.providerResourceId}:`,
        );
        logger.error(error);
      }
    }

    const existing: Map<string, DataStore> = await this.readStoresByKey(
      data.projectId,
      [...reads.keys()],
    );
    const recorded: Array<CloudReadOfStore> = [];
    // Stores read exactly as their rows say, by the readAt of the posture read.
    const unchanged: Map<string, Array<CloudReadOfStore>> = new Map();

    for (const [storeKey, { store, read }] of reads) {
      try {
        const outcome: RecordedStore = await this.upsert(
          data.projectId,
          store,
          existing.get(storeKey),
          now,
        );

        if (!outcome.isUnchanged) {
          recorded.push({ dataStoreId: outcome.dataStoreId, read });
          continue;
        }

        const postureReadAt: string = String(
          (store.columns["posture"] as JSONObject)["readAt"],
        );
        const stores: Array<CloudReadOfStore> =
          unchanged.get(postureReadAt) || [];

        stores.push({ dataStoreId: outcome.dataStoreId, read });
        unchanged.set(postureReadAt, stores);
      } catch (error) {
        logger.error(
          `DataSecurity: could not record the read of ${read.identity.providerResourceId}:`,
        );
        logger.error(error);
      }
    }

    for (const [postureReadAt, stores] of unchanged) {
      try {
        await DataStoreService.markConfigurationRead({
          projectId: data.projectId,
          dataStoreIds: stores.map((store: CloudReadOfStore): ObjectID => {
            return store.dataStoreId;
          }),
          readAt: now,
          postureReadAt,
        });

        recorded.push(...stores);
      } catch (error) {
        logger.error(
          `DataSecurity: could not record the reads of ${stores.length} stores of project ${data.projectId.toString()}:`,
        );
        logger.error(error);
      }
    }

    const synced: number = await this.syncAccess({
      projectId: data.projectId,
      stores: recorded,
      now,
    });

    await queueDataSecurityEvaluation(data.projectId);

    return synced;
  }

  // The store a cloud data-security read found, as its row should say.
  private static storeOfRead(data: {
    read: CloudDataStoreRead;
    provider: DataStoreProvider;
    cloudConnectionId: ObjectID;
    accounts: Map<string, ObjectID>;
    now: Date;
  }): DiscoveredStore {
    const { read, now } = data;
    const tags: Record<string, string> = read.tags || {};
    const columns: JSONObject = {
      name: read.identity.name,
      providerResourceId: read.identity.providerResourceId.slice(0, 500),
      cloudAccountNumber: read.identity.accountNumber.slice(0, 100),
      region: (read.identity.region || "").slice(0, 100),
      cloudConnectionId: data.cloudConnectionId,
      cloudTags: tags,
      posture: {
        ...read.posture,
        readAt: read.posture.readAt || now.toISOString(),
      } as unknown as JSONObject,
      postureIsFull: true,
      configurationReadAt: now,
      environment: inferDataStoreEnvironment(read.identity.name, tags),
    };
    const accountId: ObjectID | undefined = data.accounts.get(
      `${data.provider}|${read.identity.accountNumber}`,
    );

    if (accountId) {
      columns["cloudAccountId"] = accountId;
    }

    if (typeof read.sizeInBytes === "number") {
      columns["sizeInBytes"] = read.sizeInBytes;
    }

    if (typeof read.objectCount === "number") {
      columns["objectCount"] = read.objectCount;
    }

    if (read.lastActivityAt) {
      columns["lastActivityAt"] = read.lastActivityAt;
    }

    return {
      storeKey: cloudDataStoreKey({
        provider: data.provider,
        kind: read.identity.kind,
        providerResourceId: read.identity.providerResourceId,
      }),
      name: read.identity.name,
      kind: read.identity.kind,
      discoveredFrom: CLOUD_READ_SOURCE,
      columns,
    };
  }

  /*
   * Each read store's access entries, replaced by what the read found, a
   * hundred stores at a time (planAccessWrites): only a changed entry is
   * updated, new ones are made in one statement, revoked ones removed in
   * another, and unchanged ones only marked seen - twice a day, in one
   * statement per thousand (#12363). A batch that fails is tried again a
   * store at a time, so one store's trouble records nothing wrong for the
   * rest. Returns how many stores' entries were recorded.
   */
  private static async syncAccess(data: {
    projectId: ObjectID;
    stores: Array<CloudReadOfStore>;
    now: Date;
  }): Promise<number> {
    const notSeenSince: Date = new Date(
      data.now.getTime() - ACCESS_SEEN_REFRESH_IN_MS,
    );
    const seen: Array<ObjectID> = [];
    let synced: number = 0;

    for (
      let start: number = 0;
      start < data.stores.length;
      start += ACCESS_STORES_PER_BATCH
    ) {
      const batch: Array<CloudReadOfStore> = data.stores.slice(
        start,
        start + ACCESS_STORES_PER_BATCH,
      );

      try {
        seen.push(
          ...(await this.writeAccess({ ...data, stores: batch, notSeenSince })),
        );
        synced += batch.length;
        continue;
      } catch (error) {
        if (batch.length === 1) {
          logger.error(
            `DataSecurity: could not record the access of store ${batch[0]!.dataStoreId.toString()}:`,
          );
          logger.error(error);
          continue;
        }
      }

      for (const store of batch) {
        try {
          seen.push(
            ...(await this.writeAccess({
              ...data,
              stores: [store],
              notSeenSince,
            })),
          );
          synced++;
        } catch (error) {
          logger.error(
            `DataSecurity: could not record the access of store ${store.dataStoreId.toString()}:`,
          );
          logger.error(error);
        }
      }
    }

    try {
      await DataStoreAccessService.markSeen({
        projectId: data.projectId,
        dataStoreAccessIds: seen,
        seenAt: data.now,
        notSeenSince,
      });
    } catch (error) {
      logger.error(
        `DataSecurity: could not mark the access entries of project ${data.projectId.toString()} seen:`,
      );
      logger.error(error);
    }

    return synced;
  }

  /*
   * One batch of stores' access entries made to say what the read found.
   * Returns the unchanged entries to mark seen.
   */
  private static async writeAccess(data: {
    projectId: ObjectID;
    stores: Array<CloudReadOfStore>;
    now: Date;
    notSeenSince: Date;
  }): Promise<Array<ObjectID>> {
    const current: Array<DataStoreAccess> = [];

    await DataStoreAccessService.forEachBatchByKeyset({
      query: {
        projectId: data.projectId,
        dataStoreId: QueryHelper.anyOfIds(
          data.stores.map((store: CloudReadOfStore): ObjectID => {
            return store.dataStoreId;
          }),
        ),
      },
      select: ACCESS_COMPARE_SELECT,
      batchSize: ACCESS_READ_PAGE_SIZE,
      props: { isRoot: true },
      onBatch: (rows: Array<DataStoreAccess>): void => {
        current.push(...rows);
      },
    });

    const writes: AccessWrites = planAccessWrites({
      projectId: data.projectId,
      stores: data.stores,
      current,
      now: data.now,
      notSeenSince: data.notSeenSince,
    });

    for (const update of writes.updates) {
      await DataStoreAccessService.updateColumnsByIdWithoutHooks({
        id: update.id,
        data: update.columns as never,
      });
    }

    if (writes.creates.length > 0) {
      await DataStoreAccessService.createMany({
        items: writes.creates,
        props: { isRoot: true },
      });
    }

    /*
     * Grants the cloud no longer reports are gone; traffic-seen ones stay. A
     * thousand a statement: the DELETE binds each id it removes.
     */
    for (
      let start: number = 0;
      start < writes.revoked.length;
      start += ACCESS_REVOKE_BATCH_SIZE
    ) {
      const revoked: Array<ObjectID> = writes.revoked.slice(
        start,
        start + ACCESS_REVOKE_BATCH_SIZE,
      );

      await DataStoreAccessService.deleteBy({
        query: {
          projectId: data.projectId,
          _id: QueryHelper.anyOfIds(revoked),
        },
        limit: revoked.length,
        skip: 0,
        props: { isRoot: true },
      });
    }

    return writes.seen;
  }

  // A service's telemetry store of one signal, made the first time it is scanned.
  public static async ensureTelemetryStore(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    serviceName: string;
    kind: DataStoreKind;
  }): Promise<ObjectID | null> {
    const storeKey: string = telemetryDataStoreKey({
      serviceId: data.serviceId.toString(),
      kind: data.kind,
    });
    const found: DataStore | null = await DataStoreService.findOneBy({
      query: { projectId: data.projectId, storeKey },
      select: { _id: true },
      props: { isRoot: true },
    });

    if (found?.id) {
      await DataStoreService.updateColumnsByIdWithoutHooks({
        id: found.id,
        data: { lastSeenAt: OneUptimeDate.getCurrentDate(), isArchived: false },
      });
      return found.id;
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const name: string = `${data.serviceName} · ${data.kind}`;
    const info: DataStoreKindInfo | undefined = getDataStoreKindInfo(data.kind);
    const row: DataStore = new DataStore();
    row.projectId = data.projectId;
    row.storeKey = storeKey;
    row.name = name.slice(0, 500);
    row.kind = data.kind;

    if (info) {
      row.provider = info.provider;
      row.family = info.family;
    }

    row.discoveredFrom = "Telemetry";

    // Session replays belong to a RUM application, which is not a service.
    if (data.kind !== DataStoreKind.TelemetrySessionReplays) {
      row.serviceId = data.serviceId;
    }

    row.environment = inferDataStoreEnvironment(data.serviceName, {});
    row.firstSeenAt = now;
    row.lastSeenAt = now;

    try {
      const created: DataStore = await DataStoreService.create({
        data: row,
        props: { isRoot: true },
      });

      return created.id || null;
    } catch (error) {
      // Another scan made it first - or the row could not be made at all.
      const raced: DataStore | null = await DataStoreService.findOneBy({
        query: { projectId: data.projectId, storeKey },
        select: { _id: true },
        props: { isRoot: true },
      });

      if (!raced?.id) {
        logger.error(
          `DataSecurity: could not record the ${data.kind} store of ${data.serviceId.toString()}:`,
        );
        logger.error(error);
      }

      return raced?.id || null;
    }
  }
}
