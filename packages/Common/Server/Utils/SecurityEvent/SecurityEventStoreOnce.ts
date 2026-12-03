import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import {
  SecurityEventConnectorCatalog,
  SecurityEventConnectorDefinition,
} from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import NormalizedSecurityEvent from "../../../Types/SecurityEvent/NormalizedSecurityEvent";
import StartAndEndTime from "../../../Types/Time/StartAndEndTime";
import SecurityLogFormat, {
  getSecurityLogFormatDefinition,
} from "../../../Types/SecurityEvent/SecurityLogFormat";
import { ENTRA_ID_PRODUCT_NAME } from "../../../Utils/SecurityEvent/Connectors/EntraIdNormalizer";
import { AZURE_RESOURCE_LOG_PRODUCT_NAMES } from "../../../Utils/SecurityEvent/LogParsers/AzureResourceLogParser";
import Semaphore, { SemaphoreMutex } from "../../Infrastructure/Semaphore";
import logger from "../Logger";
import SecurityEventDedupe from "./SecurityEventDedupe";

/*
 * RECORDS MORE THAN ONE WAY BRINGS IN, STORED ONCE.
 *
 * Some records reach OneUptime two ways, and each way gives a record the
 * same event id (its id at the source):
 *
 *   - a Microsoft Entra ID sign-in, directory change or risk detection,
 *     read by the Microsoft Entra ID connection from Microsoft Graph, and
 *     by "Your logs" from what an Azure diagnostic setting exported
 *     (EntraIdNormalizer reads both);
 *   - an AWS CloudTrail, Google Cloud or Azure Activity Log audit record,
 *     read by "Your logs" from the logs - a pipeline's, or the ones the
 *     account's own stream delivers (#10032) - and by Cloud audit logs from
 *     the cloud account connected under Cloud
 *     (CloudAudit/CloudAuditSecurityEvents). CloudTrail's eventID and
 *     Google's insertId are in every shape of a record; the Azure Activity
 *     Log's export has no eventDataId, so its records are known by an id
 *     made of what both of its shapes say (getAzureActivityRecordUid), and
 *     looked up by the eventDataId they were stored by before as well.
 *
 * Whichever way stores a record second looks its id up first and skips it,
 * under a lock of the record's product that every way takes around its
 * look-up and its insert, and inserts synchronously, so the two cannot both
 * miss each other. A way that cannot take the lock (no Valkey, a holder
 * that stalled) still looks up before it inserts: only two stores of the
 * same record in the same second would slip past then.
 */

/*
 * The products whose audit records Cloud audit logs reads from a connected
 * cloud account as well (CloudAuditSecurityEvents), and stores stamped
 * with when it stored them, the record's own time kept beside it. A copy
 * of one of their records can have any time from the record's own to now.
 */
export const STAMPED_WHEN_STORED_PRODUCT_NAMES: ReadonlyArray<string> = [
  SecurityLogFormat.AwsCloudTrail,
  SecurityLogFormat.GoogleCloudAudit,
  SecurityLogFormat.AzureActivity,
]
  .map((format: SecurityLogFormat): string => {
    return getSecurityLogFormatDefinition(format)?.productName || "";
  })
  .filter((name: string): boolean => {
    return name.length > 0;
  });

/*
 * The products whose records more than one way stores, by the name they
 * carry - and an Azure resource's own audit log (#10110): a key vault's,
 * a storage account's or Azure SQL's record arrives through the account's
 * stream and a pipeline alike, or twice from an event hub that delivers
 * at least once, and is known by an id made of what it says of itself
 * (getAzureResourceLogRecordUid).
 */
export const SHARED_RECORD_PRODUCT_NAMES: ReadonlyArray<string> = [
  ENTRA_ID_PRODUCT_NAME,
  ...STAMPED_WHEN_STORED_PRODUCT_NAMES,
  ...AZURE_RESOURCE_LOG_PRODUCT_NAMES,
].filter((name: string): boolean => {
  return name.length > 0;
});

export const SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE: string =
  "SecurityEventProductStore";

/*
 * Long enough for one look-up read (SECURITY_EVENT_DEDUPE_READ_TIME_LIMIT_IN_SECONDS)
 * and one insert. The lock is never kept on a timer, so a holder whose work
 * stalled cannot hold it for as long as its process lives: a look-up of
 * several reads keeps it between them, and before the insert after it
 * (keepLock, once PRODUCT_LOCK_KEEP_AFTER_MS has passed since it was last
 * kept). Before #12238 it lasted 30 seconds and was never kept, so a
 * look-up that took longer went on, and inserted, without it.
 */
export const PRODUCT_LOCK_TIMEOUT_MS: number = 60 * 1000;
const PRODUCT_LOCK_ACQUIRE_TIMEOUT_MS: number = 15 * 1000;
export const PRODUCT_LOCK_KEEP_AFTER_MS: number = 10 * 1000;

// Keeps the product lock a piece of work holds for another PRODUCT_LOCK_TIMEOUT_MS. Never throws.
export type KeepProductLock = () => Promise<void>;

// An event id that is the record's own, not one made up from the log line.
function hasRecordId(event: NormalizedSecurityEvent): boolean {
  return Boolean(event.eventUid) && !event.eventUid.startsWith("log:");
}

/*
 * Every id the record may be stored under: its own, and the ones an older
 * reading of it stored it by (NormalizedSecurityEvent.eventUidAliases) - an
 * Azure Activity Log record by its eventDataId (#10032), a change of a
 * risky user's risk by the user's id (#12484).
 */
export function getStoredUidsOf(event: NormalizedSecurityEvent): Array<string> {
  return [
    event.eventUid,
    ...(event.eventUidAliases || []).filter((alias: string): boolean => {
      return typeof alias === "string" && alias.length > 0;
    }),
  ];
}

/*
 * Whether a record is stored already: under its own id, wherever the
 * look-up found it, or under an id an older reading stored it by where a
 * copy of this very record can be (SecurityEventDedupe.getStoredTimeRange).
 * An older id can be one several records shared: every change of a
 * Microsoft Entra ID risky user's risk was stored under the user's id
 * before #12484. A copy under it found at another change's time is that
 * change's, and this one is stored. An id found at times the look-up did
 * not say is taken as stored, as before.
 */
export function isStoredAlready(data: {
  event: NormalizedSecurityEvent;
  // The ids the look-up found, and each one's times (findExistingEventUids' storedAt).
  existing: Set<string>;
  storedAt: Map<string, Array<Date>>;
  // As the look-up was planned (SecurityEventDedupe.lookupOf).
  now: Date;
  storedUntilNow: boolean;
}): boolean {
  if (data.existing.has(data.event.eventUid)) {
    return true;
  }

  const found: Array<string> = getStoredUidsOf(data.event)
    .slice(1)
    .filter((uid: string): boolean => {
      return data.existing.has(uid);
    });

  if (found.length === 0) {
    return false;
  }

  const range: StartAndEndTime | null = SecurityEventDedupe.getStoredTimeRange(
    data.event,
    {
      now: data.now,
      storedUntilNow: data.storedUntilNow,
    },
  );

  return found.some((uid: string): boolean => {
    const times: Array<Date> = data.storedAt.get(uid) || [];

    if (range === null || times.length === 0) {
      return true;
    }

    return times.some((time: Date): boolean => {
      return (
        time.getTime() >= range.startTime.getTime() &&
        time.getTime() <= range.endTime.getTime()
      );
    });
  });
}

export interface SharedRecordGroup {
  vendorName: string;
  productName: string;
  events: Array<NormalizedSecurityEvent>;
}

export default class SecurityEventStoreOnce {
  // Whether more than one way stores this product's records.
  public static isSharedProduct(productName: string): boolean {
    return SHARED_RECORD_PRODUCT_NAMES.includes(productName);
  }

  /*
   * Whether a copy of this product's record can have any time up to now:
   * another way stores it stamped with when it stored it (Cloud audit logs).
   */
  public static isStampedWhenStored(productName: string): boolean {
    return STAMPED_WHEN_STORED_PRODUCT_NAMES.includes(productName);
  }

  // Whether more than one way can bring in this event's record.
  public static isSharedRecord(event: NormalizedSecurityEvent): boolean {
    return (
      SecurityEventStoreOnce.isSharedProduct(event.productName) &&
      hasRecordId(event)
    );
  }

  /*
   * A batch split into the records more than one way can bring in - by
   * vendor and product, the dedupe's scope - and the rest, in their order.
   */
  public static split(events: Array<NormalizedSecurityEvent>): {
    shared: Array<SharedRecordGroup>;
    rest: Array<NormalizedSecurityEvent>;
  } {
    const groups: Map<string, SharedRecordGroup> = new Map();
    const rest: Array<NormalizedSecurityEvent> = [];

    for (const event of events) {
      if (!SecurityEventStoreOnce.isSharedRecord(event)) {
        rest.push(event);
        continue;
      }

      const key: string = JSON.stringify([event.vendorName, event.productName]);
      const group: SharedRecordGroup = groups.get(key) || {
        vendorName: event.vendorName,
        productName: event.productName,
        events: [],
      };

      group.events.push(event);
      groups.set(key, group);
    }

    return { shared: Array.from(groups.values()), rest };
  }

  /*
   * The lock a product's records are looked up and inserted under, the
   * same whichever way stores them. A product a connection imports keeps
   * its connection's provider in the key.
   */
  public static lockKey(projectId: ObjectID, productName: string): string {
    const connector: SecurityEventConnectorDefinition | undefined =
      SecurityEventConnectorCatalog.find(
        (definition: SecurityEventConnectorDefinition): boolean => {
          return definition.productName === productName;
        },
      );

    return `${projectId.toString()}:${connector ? connector.provider : `product:${productName}`}`;
  }

  /*
   * Runs `work` holding the product's lock - or without it, when it cannot
   * be had. `work` keeps the lock (KeepProductLock) between the steps of a
   * look-up that takes long, and before its insert.
   */
  public static async withProductLock<T>(data: {
    projectId: ObjectID;
    productName: string;
    work: (keepLock: KeepProductLock) => Promise<T>;
  }): Promise<T> {
    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        namespace: SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE,
        key: SecurityEventStoreOnce.lockKey(data.projectId, data.productName),
        lockTimeout: PRODUCT_LOCK_TIMEOUT_MS,
        acquireTimeout: PRODUCT_LOCK_ACQUIRE_TIMEOUT_MS,
        retryInterval: 100,
        refreshInterval: 0,
      });
    } catch (error) {
      logger.warn(
        `SecurityEventStoreOnce: storing ${data.productName} records of project ${data.projectId.toString()} without the product lock: ${error instanceof Error ? error.message : String(error)}`,
      );
    }

    let keptAtMs: number = Date.now();
    let kept: SemaphoreMutex | null = mutex;
    const keepLock: KeepProductLock = async (): Promise<void> => {
      if (!kept || Date.now() - keptAtMs < PRODUCT_LOCK_KEEP_AFTER_MS) {
        return;
      }

      keptAtMs = Date.now();

      try {
        if (!(await Semaphore.keepLock(kept))) {
          kept = null;
          logger.warn(
            `SecurityEventStoreOnce: the product lock for ${data.productName} records of project ${data.projectId.toString()} ran out before they were stored; storing them without it.`,
          );
        }
      } catch (error) {
        logger.warn(
          `SecurityEventStoreOnce: could not keep the product lock for ${data.productName} records of project ${data.projectId.toString()}: ${error instanceof Error ? error.message : String(error)}`,
        );
      }
    };

    try {
      return await data.work(keepLock);
    } finally {
      if (mutex) {
        try {
          await Semaphore.release(mutex);
        } catch (error) {
          logger.error(
            `SecurityEventStoreOnce: could not release the product lock: ${error instanceof Error ? error.message : String(error)}`,
          );
        }
      }
    }
  }

  /*
   * A group's records the project does not hold yet - one of each id, none
   * it stored before - handed to `insert` under the product's lock, and
   * returned. `insert` must write synchronously, so the next way to look
   * finds them.
   */
  public static async storeNew(data: {
    projectId: ObjectID;
    group: SharedRecordGroup;
    insert: (events: Array<NormalizedSecurityEvent>) => Promise<void>;
  }): Promise<Array<NormalizedSecurityEvent>> {
    const seen: Set<string> = new Set();
    const unique: Array<NormalizedSecurityEvent> = data.group.events.filter(
      (event: NormalizedSecurityEvent): boolean => {
        if (seen.has(event.eventUid)) {
          return false;
        }

        seen.add(event.eventUid);
        return true;
      },
    );

    if (unique.length === 0) {
      return [];
    }

    return SecurityEventStoreOnce.withProductLock({
      projectId: data.projectId,
      productName: data.group.productName,
      work: async (
        keepLock: KeepProductLock,
      ): Promise<Array<NormalizedSecurityEvent>> => {
        /*
         * Each record under every id it may be stored by (getStoredUidsOf),
         * read where its copy can be: around its time, and on to now when
         * Cloud audit logs may have stored it stamped with when it did.
         */
        const now: Date = OneUptimeDate.getCurrentDate();
        const storedUntilNow: boolean =
          SecurityEventStoreOnce.isStampedWhenStored(data.group.productName);
        // When each copy was stored, read only for a group with an older id to hold to it.
        const storedAt: Map<string, Array<Date>> | undefined = unique.some(
          (event: NormalizedSecurityEvent): boolean => {
            return getStoredUidsOf(event).length > 1;
          },
        )
          ? new Map()
          : undefined;
        const existing: Set<string> =
          await SecurityEventDedupe.findExistingEventUids({
            projectId: data.projectId,
            vendorName: data.group.vendorName,
            productName: data.group.productName,
            ...SecurityEventDedupe.lookupOf(unique, { now, storedUntilNow }),
            storedAt,
            keepLock,
          });
        // A record stored before under any of its ids is stored already.
        const fresh: Array<NormalizedSecurityEvent> = unique.filter(
          (event: NormalizedSecurityEvent): boolean => {
            return !isStoredAlready({
              event,
              existing,
              storedAt: storedAt || new Map(),
              now,
              storedUntilNow,
            });
          },
        );

        if (fresh.length > 0) {
          await keepLock();
          await data.insert(fresh);
        }

        return fresh;
      },
    });
  }
}
