import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import logger from "Common/Server/Utils/Logger";
import InstanceHealthLog from "Common/Models/DatabaseModels/InstanceHealthLog";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONObject } from "Common/Types/JSON";
import {
  redactValueForSupportBundle,
  scrubSecretsFromMessage,
  toIsoOrNull,
} from "./AdminHealthProbes";

/*
 * THE LAST 30 DAYS OF THIS INSTALL'S HEALTH, FOR THE SUPPORT BUNDLE
 * (#12796).
 *
 * The bundle holds the month in three parts, one per record, each read
 * once:
 *
 *   - `history`, written here: the instance health log of the window
 *     (OneUptime Health > Instance Logs) - capacity notifications,
 *     ClickHouse pruning runs, log levels raised - newest first, scrubbed
 *     as every log line the bundle carries is;
 *   - `receivingHistory`: when OneUptime was not receiving data, and the
 *     telemetry it accepted and lost, from the receiving and loss records
 *     (#12761, Common/Server/Utils/InstanceHealth/ReceivingHistory);
 *   - `doctorHistory`: when each Health finding was open, and what changed
 *     on the server (#12786, #12800).
 *
 * `history` names the other two (HISTORY_ELSEWHERE_NOTE), so whoever reads
 * the bundle finds them. The list holds at most
 * SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES, the newest, and says when it was cut
 * short; when it cannot be read, it says why, and the bundle's other parts
 * are still read.
 */

// The same month as the bundle's `receivingHistory` and `doctorHistory`.
export const SUPPORT_BUNDLE_HISTORY_DAYS: number = 30;
export const SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES: number = 500;

export const HISTORY_ELSEWHERE_NOTE: string =
  "When OneUptime was not receiving and the telemetry it lost are under `receivingHistory`; when each Health finding was open, and what changed on the server, under `doctorHistory`.";

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// What the log says when it could not be read.
const unreadable: (what: string, err: unknown) => string = (
  what: string,
  err: unknown,
): string => {
  logger.error(`AdminHealth: could not read ${what} for the support bundle`);
  logger.error(err);

  return scrubSecretsFromMessage(
    `${what} could not be read: ${err instanceof Error ? err.message : String(err)}`,
  );
};

const readInstanceHealthLog: (since: Date) => Promise<JSONObject> = async (
  since: Date,
): Promise<JSONObject> => {
  try {
    const logs: Array<InstanceHealthLog> =
      await InstanceHealthLogService.findBy({
        query: {
          createdAt: QueryHelper.greaterThanEqualTo(since),
        },
        select: {
          eventType: true,
          status: true,
          message: true,
          completedAt: true,
          nextCheckAt: true,
          capacityBeforePercent: true,
          capacityAfterPercent: true,
          thresholdPercent: true,
          targetPercent: true,
          estimatedFreedBytes: true,
          metadata: true,
          createdAt: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        skip: 0,
        // One more than is listed: whether the list was cut short.
        limit: SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES + 1,
        props: {
          isRoot: true,
        },
      });

    return {
      entries: logs
        .slice(0, SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES)
        .map((log: InstanceHealthLog): JSONObject => {
          return {
            createdAt: toIsoOrNull(log.createdAt),
            eventType: log.eventType || null,
            status: log.status || null,
            message: scrubSecretsFromMessage(log.message || ""),
            completedAt: toIsoOrNull(log.completedAt),
            nextCheckAt: toIsoOrNull(log.nextCheckAt),
            capacityBeforePercent: log.capacityBeforePercent ?? null,
            capacityAfterPercent: log.capacityAfterPercent ?? null,
            thresholdPercent: log.thresholdPercent ?? null,
            targetPercent: log.targetPercent ?? null,
            estimatedFreedBytes: log.estimatedFreedBytes ?? null,
            metadata: log.metadata
              ? redactValueForSupportBundle(log.metadata, "Metadata")
              : null,
          };
        }),
      isTruncated: logs.length > SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES,
      error: null,
    };
  } catch (err) {
    return {
      entries: [],
      isTruncated: false,
      error: unreadable("The instance health log", err),
    };
  }
};

export async function getSupportBundleHistory(
  now: Date = new Date(),
): Promise<JSONObject> {
  const since: Date = new Date(
    now.getTime() - SUPPORT_BUNDLE_HISTORY_DAYS * DAY_IN_MS,
  );

  const base: JSONObject = {
    windowDays: SUPPORT_BUNDLE_HISTORY_DAYS,
    since: since.toISOString(),
    maxEntries: SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES,
    note: HISTORY_ELSEWHERE_NOTE,
  };

  if (!PostgresAppInstance.getDataSource()) {
    return {
      ...base,
      instanceHealthLog: {
        entries: [],
        isTruncated: false,
        error: "Postgres is not connected.",
      },
    };
  }

  return { ...base, instanceHealthLog: await readInstanceHealthLog(since) };
}
