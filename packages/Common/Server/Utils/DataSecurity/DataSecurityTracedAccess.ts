import DataStoreAccess from "../../../Models/DatabaseModels/DataStoreAccess";
import DataStoreAccessService from "../../Services/DataStoreAccessService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import {
  ACCESS_COMPARE_SELECT,
  ACCESS_READ_PAGE_SIZE,
  ACCESS_REVOKE_BATCH_SIZE,
  ACCESS_SEEN_REFRESH_IN_MS,
} from "./DataSecurityDiscovery";
import { getChangedColumns, isSeenSince } from "./RowChanges";
import {
  DataStoreAccessEntry,
  DataStoreAccessLevel,
  DataStorePrincipalType,
  getDataStoreAccessKey,
} from "../../../Types/DataSecurity/DataStoreAccess";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * THE SERVICES SEEN USING A STORE, AS WHO CAN REACH IT.
 *
 * A cloud's access settings say who may reach a store; traces say who
 * does. Each service the service map shows calling a store
 * (DataSecurityFlows' Uses flows) is one access entry of that store: the
 * service, Read, "Seen in traces", last used when the service map last saw
 * the call. A service reads what it calls, in practice; which way the data
 * goes is not in the service map's edge.
 *
 * The entries are the traces' own: a cloud's read never removes one
 * (DataSecurityDiscovery keeps them), and this removes the ones whose
 * service no longer calls the store - only after a read of the service map
 * that worked, so a failed read takes nothing away.
 *
 * Every evaluation of the project runs this, and which service uses which
 * store rarely changes between two of them. So each entry is compared with
 * its row, as a cloud read's are (#12363), and only what changed is written
 * (#12492): a new entry made, a few hundred a statement; a changed one
 * updated; one whose service stopped calling the store removed, a thousand a
 * statement; one seen again as it is only marked seen, twice a day. The map
 * sees a busy service's calls again every few minutes, so an entry's last
 * use is written again once it moved an hour (TRACED_USE_REFRESH_IN_MS), a
 * thousand entries a statement.
 */

export const TRACED_ACCESS_VIA: string = "Seen in traces";

// The most traced entries one project keeps.
export const MAX_TRACED_ACCESS_ENTRIES: number = 10000;

/*
 * How far the service map's last sight of a call must move from its entry's
 * last use before the entry's last use is written again: an hour, as a
 * table's last read moves (DataAssetReads). Unused access is counted in days
 * (UNUSED_ACCESS_DAYS), and "last used" within the hour says what it needs
 * to (#12492).
 */
export const TRACED_USE_REFRESH_IN_MS: number = 60 * 60 * 1000;

// The most new traced entries one statement inserts.
export const TRACED_ACCESS_CREATE_BATCH_SIZE: number = 500;

export interface TracedUse {
  dataStoreId: ObjectID;
  serviceId?: ObjectID | undefined;
  serviceName: string;
  // When the service map last saw the service call the store.
  seenAt: Date;
}

/*
 * The service as an access entry: its id is its principal, so a renamed
 * service stays one identity; a service the map names but OneUptime holds
 * no record of goes by its name.
 */
export function tracedAccessEntry(use: TracedUse): DataStoreAccessEntry {
  const name: string = (use.serviceName || "").trim().slice(0, 500);

  return {
    principal: use.serviceId
      ? use.serviceId.toString()
      : `service:${name}`.slice(0, 500),
    principalName: name || undefined,
    principalType: DataStorePrincipalType.Service,
    accessLevel: DataStoreAccessLevel.Read,
    grantedVia: TRACED_ACCESS_VIA,
    isExternal: false,
    isPublic: false,
    isSeenInTraces: true,
    lastUsedAt: use.seenAt,
  };
}

// The columns a traced entry's row holds: all but when it was seen.
function tracedAccessColumns(entry: DataStoreAccessEntry): JSONObject {
  const columns: JSONObject = {
    principal: entry.principal,
    principalType: entry.principalType,
    accessLevel: entry.accessLevel,
    grantedVia: entry.grantedVia,
    isExternal: false,
    isPublic: false,
    isSeenInTraces: true,
    lastUsedAt: entry.lastUsedAt,
  };

  if (entry.principalName) {
    columns["principalName"] = entry.principalName;
  }

  return columns;
}

/*
 * Whether the service map's last sight of a call is far enough from the
 * entry's last use to write it: an hour or more either way, or the entry
 * holds none.
 */
export function isTracedUseMoved(
  seenAt: Date,
  lastUsedAt: Date | string | null | undefined,
): boolean {
  if (!lastUsedAt) {
    return true;
  }

  const usedAt: number = new Date(lastUsedAt).getTime();

  return (
    !Number.isFinite(usedAt) ||
    Math.abs(seenAt.getTime() - usedAt) >= TRACED_USE_REFRESH_IN_MS
  );
}

// What a project's traced entries need written.
export interface TracedAccessWrites {
  // Entries whose columns changed: those columns, and lastSeenAt.
  updates: Array<{
    id: ObjectID;
    columns: JSONObject;
    // Who uses which store, for a failure's log.
    name: string;
    dataStoreId: ObjectID;
  }>;
  // Entries otherwise as they are, whose last use moved an hour or more.
  usedAgain: Array<{ id: ObjectID; lastUsedAt: Date }>;
  creates: Array<DataStoreAccess>;
  // Entries seen again as they are, and not marked seen lately.
  seen: Array<ObjectID>;
  // Entries whose service no longer calls the store.
  removed: Array<ObjectID>;
}

// One service's entry of one store, as the service map shows it.
interface TracedEntry {
  dataStoreId: ObjectID;
  accessKey: string;
  entry: DataStoreAccessEntry;
  seenAt: Date;
}

/*
 * One entry per service and store, by the store and its access key. The
 * map can name the same call twice: the sighting it saw last is kept, so
 * which one it named first never moves an entry back and forth.
 */
function tracedEntries(
  uses: ReadonlyArray<TracedUse>,
): Map<string, TracedEntry> {
  const entries: Map<string, TracedEntry> = new Map();

  for (const use of uses.slice(0, MAX_TRACED_ACCESS_ENTRIES)) {
    const entry: DataStoreAccessEntry = tracedAccessEntry(use);
    const accessKey: string = getDataStoreAccessKey(entry);
    const key: string = `${use.dataStoreId.toString()}|${accessKey}`;
    const kept: TracedEntry | undefined = entries.get(key);

    if (!kept || use.seenAt.getTime() > kept.seenAt.getTime()) {
      entries.set(key, {
        dataStoreId: use.dataStoreId,
        accessKey,
        entry,
        seenAt: use.seenAt,
      });
    }
  }

  return entries;
}

/*
 * The writes that make a project's traced entries say what the service map
 * shows, worked out from their rows (#12492).
 */
export function planTracedAccessWrites(data: {
  projectId: ObjectID;
  uses: ReadonlyArray<TracedUse>;
  current: ReadonlyArray<DataStoreAccess>;
  now: Date;
  notSeenSince: Date;
}): TracedAccessWrites {
  const writes: TracedAccessWrites = {
    updates: [],
    usedAgain: [],
    creates: [],
    seen: [],
    removed: [],
  };
  const byKey: Map<string, DataStoreAccess> = new Map();

  for (const row of data.current) {
    byKey.set(`${row.dataStoreId?.toString()}|${row.accessKey || ""}`, row);
  }

  const wanted: Map<string, TracedEntry> = tracedEntries(data.uses);

  for (const [key, traced] of wanted) {
    const columns: JSONObject = tracedAccessColumns(traced.entry);
    const row: DataStoreAccess | undefined = byKey.get(key);

    if (row?.id) {
      const changed: JSONObject = getChangedColumns({ wanted: columns, row });
      const changedColumns: Array<string> = Object.keys(changed);

      if (
        changedColumns.some((column: string): boolean => {
          return column !== "lastUsedAt";
        })
      ) {
        writes.updates.push({
          id: row.id,
          columns: { ...changed, lastSeenAt: data.now },
          name: traced.entry.principalName || traced.entry.principal,
          dataStoreId: traced.dataStoreId,
        });
      } else if (
        changedColumns.length > 0 &&
        isTracedUseMoved(traced.seenAt, row.lastUsedAt)
      ) {
        writes.usedAgain.push({ id: row.id, lastUsedAt: traced.seenAt });
      } else if (!isSeenSince(row.lastSeenAt, data.notSeenSince)) {
        writes.seen.push(row.id);
      }

      continue;
    }

    const access: DataStoreAccess = new DataStoreAccess();
    access.projectId = data.projectId;
    access.dataStoreId = traced.dataStoreId;
    access.accessKey = traced.accessKey;
    access.firstSeenAt = data.now;
    access.lastSeenAt = data.now;

    for (const [column, value] of Object.entries(columns)) {
      access.setColumnValue(column, value);
    }

    writes.creates.push(access);
  }

  for (const [key, row] of byKey) {
    if (row.id && !wanted.has(key)) {
      writes.removed.push(row.id);
    }
  }

  return writes;
}

export default class DataSecurityTracedAccess {
  public static async sync(data: {
    projectId: ObjectID;
    uses: ReadonlyArray<TracedUse>;
    now: Date;
  }): Promise<void> {
    const current: Array<DataStoreAccess> = [];

    await DataStoreAccessService.forEachBatchByKeyset({
      query: { projectId: data.projectId, isSeenInTraces: true },
      select: ACCESS_COMPARE_SELECT,
      batchSize: ACCESS_READ_PAGE_SIZE,
      props: { isRoot: true },
      onBatch: (rows: Array<DataStoreAccess>): void => {
        current.push(...rows);
      },
    });

    const notSeenSince: Date = new Date(
      data.now.getTime() - ACCESS_SEEN_REFRESH_IN_MS,
    );
    const writes: TracedAccessWrites = planTracedAccessWrites({
      ...data,
      current,
      notSeenSince,
    });

    // A changed entry, such as a renamed service's: rare, so one at a time.
    for (const update of writes.updates) {
      try {
        await DataStoreAccessService.updateColumnsByIdWithoutHooks({
          id: update.id,
          data: update.columns as never,
        });
      } catch (error) {
        logger.error(
          `DataSecurity: could not record ${update.name} using store ${update.dataStoreId.toString()}:`,
        );
        logger.error(error);
      }
    }

    if (writes.usedAgain.length > 0) {
      try {
        await DataStoreAccessService.markUsed({
          projectId: data.projectId,
          uses: writes.usedAgain.map(
            (used: {
              id: ObjectID;
              lastUsedAt: Date;
            }): { dataStoreAccessId: ObjectID; lastUsedAt: Date } => {
              return {
                dataStoreAccessId: used.id,
                lastUsedAt: used.lastUsedAt,
              };
            },
          ),
          seenAt: data.now,
        });
      } catch (error) {
        logger.error(
          `DataSecurity: could not record when the services of project ${data.projectId.toString()} last used their stores:`,
        );
        logger.error(error);
      }
    }

    await this.createEntries(writes.creates);

    if (writes.seen.length > 0) {
      try {
        await DataStoreAccessService.markSeen({
          projectId: data.projectId,
          dataStoreAccessIds: writes.seen,
          seenAt: data.now,
          notSeenSince,
        });
      } catch (error) {
        logger.error(
          `DataSecurity: could not mark the traced access entries of project ${data.projectId.toString()} seen:`,
        );
        logger.error(error);
      }
    }

    // A thousand a statement: the DELETE binds each id it removes.
    for (
      let start: number = 0;
      start < writes.removed.length;
      start += ACCESS_REVOKE_BATCH_SIZE
    ) {
      const removed: Array<ObjectID> = writes.removed.slice(
        start,
        start + ACCESS_REVOKE_BATCH_SIZE,
      );

      try {
        await DataStoreAccessService.deleteBy({
          query: {
            projectId: data.projectId,
            _id: QueryHelper.anyOfIds(removed),
          },
          limit: removed.length,
          skip: 0,
          props: { isRoot: true },
        });
      } catch (error) {
        logger.error(
          `DataSecurity: could not remove ${removed.length} traced access entries of project ${data.projectId.toString()}:`,
        );
        logger.error(error);
      }
    }
  }

  /*
   * New entries, a statement for each TRACED_ACCESS_CREATE_BATCH_SIZE. A
   * statement that fails inserts none of its rows, so its entries are tried
   * again one at a time: one entry's trouble records nothing wrong for the
   * rest.
   */
  private static async createEntries(
    creates: Array<DataStoreAccess>,
  ): Promise<void> {
    for (
      let start: number = 0;
      start < creates.length;
      start += TRACED_ACCESS_CREATE_BATCH_SIZE
    ) {
      const batch: Array<DataStoreAccess> = creates.slice(
        start,
        start + TRACED_ACCESS_CREATE_BATCH_SIZE,
      );

      try {
        await DataStoreAccessService.createMany({
          items: batch,
          props: { isRoot: true },
        });
        continue;
      } catch (error) {
        if (batch.length === 1) {
          this.logNotCreated(batch[0]!, error);
          continue;
        }
      }

      for (const access of batch) {
        try {
          await DataStoreAccessService.createMany({
            items: [access],
            props: { isRoot: true },
          });
        } catch (error) {
          this.logNotCreated(access, error);
        }
      }
    }
  }

  private static logNotCreated(access: DataStoreAccess, error: unknown): void {
    logger.error(
      `DataSecurity: could not record ${access.principalName || access.principal} using store ${access.dataStoreId?.toString()}:`,
    );
    logger.error(error);
  }
}
