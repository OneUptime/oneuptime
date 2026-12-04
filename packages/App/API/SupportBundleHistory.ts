import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import InstanceIngestLossPeriodService, {
  IngestLossPeriod,
} from "Common/Server/Services/InstanceIngestLossPeriodService";
import InstanceReceivingPeriodService, {
  ReceivingLedgerRead,
} from "Common/Server/Services/InstanceReceivingPeriodService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import logger from "Common/Server/Utils/Logger";
import InstanceHealthLog from "Common/Models/DatabaseModels/InstanceHealthLog";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ReceivingGapsUtil, {
  ReceivingGap,
} from "Common/Utils/Telemetry/ReceivingGaps";
import {
  redactValueForSupportBundle,
  scrubSecretsFromText,
  toIsoOrNull,
} from "./AdminHealthProbes";

/*
 * THE LAST 30 DAYS OF THIS INSTALL'S HEALTH, FOR THE SUPPORT BUNDLE
 * (#12796).
 *
 *   - instanceHealthLog: the instance health log of the window (OneUptime
 *     Health > Instance Logs) - capacity notifications, ClickHouse pruning
 *     runs, log levels raised - newest first, scrubbed as every log line
 *     the bundle carries is;
 *   - notReceiving: when OneUptime was not receiving data - a restart, an
 *     upgrade, a datastore it could not reach - and the reconnect grace
 *     after each, from the receiving ledger (InstanceReceivingPeriod,
 *     #12761);
 *   - ingestLoss: when it received telemetry it could not store
 *     (InstanceIngestLossPeriod);
 *   - findingPeriods: when each Health finding was open (#12786), which
 *     this release does not record yet: null, and the bundle says so.
 *
 * Each list holds at most SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES, the newest,
 * and says when it was cut short. A part that cannot be read says why,
 * and the others are still read.
 */

export const SUPPORT_BUNDLE_HISTORY_DAYS: number = 30;
export const SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES: number = 500;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// What a part says when it could not be read.
const unreadable: (what: string, err: unknown) => string = (
  what: string,
  err: unknown,
): string => {
  logger.error(`AdminHealth: could not read ${what} for the support bundle`);
  logger.error(err);

  return scrubSecretsFromText(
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
            message: scrubSecretsFromText(log.message || ""),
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

const readNotReceiving: (
  since: Date,
  now: Date,
) => Promise<JSONObject> = async (
  since: Date,
  now: Date,
): Promise<JSONObject> => {
  try {
    const ledger: ReceivingLedgerRead =
      await InstanceReceivingPeriodService.readLedger({
        startsAt: since,
        endsAt: now,
      });
    // Oldest first.
    const gaps: Array<ReceivingGap> = ReceivingGapsUtil.clip(
      ReceivingGapsUtil.gapsFromPeriods({
        periods: ledger.periods,
        latestReceivingAt: ledger.latestReceivingAt,
        now: ledger.now,
      }),
      since,
      ledger.now,
    );

    return {
      // The newest first.
      gaps: ReceivingGapsUtil.toJSON(
        gaps.slice(-SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES),
      ).reverse(),
      latestReceivingAt: toIsoOrNull(ledger.latestReceivingAt),
      isTruncated: gaps.length > SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES,
      error: null,
    };
  } catch (err) {
    return {
      gaps: [],
      latestReceivingAt: null,
      isTruncated: false,
      error: unreadable("When OneUptime was receiving", err),
    };
  }
};

const readIngestLoss: (since: Date, now: Date) => Promise<JSONObject> = async (
  since: Date,
  now: Date,
): Promise<JSONObject> => {
  try {
    const periods: Array<IngestLossPeriod> = (
      await InstanceIngestLossPeriodService.readLossPeriods({
        startsAt: since,
        endsAt: now,
      })
    ).reverse();

    return {
      // The newest first.
      periods: periods
        .slice(0, SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES)
        .map((period: IngestLossPeriod): JSONObject => {
          return {
            startedAt: toIsoOrNull(period.startedAt),
            lastLostAt: toIsoOrNull(period.lastLostAt),
          };
        }) as JSONArray,
      isTruncated: periods.length > SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES,
      error: null,
    };
  } catch (err) {
    return {
      periods: [],
      isTruncated: false,
      error: unreadable("When telemetry could not be stored", err),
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
    // When each Health finding was open (#12786): not recorded yet.
    findingPeriods: null,
    findingPeriodsNote:
      "This release does not record when each Health finding was open; the doctor's current findings are under `doctor`.",
  };

  if (!PostgresAppInstance.getDataSource()) {
    const error: string = "Postgres is not connected.";

    return {
      ...base,
      instanceHealthLog: { entries: [], isTruncated: false, error },
      notReceiving: {
        gaps: [],
        latestReceivingAt: null,
        isTruncated: false,
        error,
      },
      ingestLoss: { periods: [], isTruncated: false, error },
    };
  }

  const [instanceHealthLog, notReceiving, ingestLoss]: [
    JSONObject,
    JSONObject,
    JSONObject,
  ] = await Promise.all([
    readInstanceHealthLog(since),
    readNotReceiving(since, now),
    readIngestLoss(since, now),
  ]);

  return { ...base, instanceHealthLog, notReceiving, ingestLoss };
}
