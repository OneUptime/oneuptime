import { ResponseJSON, ResultSet } from "@clickhouse/client";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../Types/SecurityEvent/NormalizedSecurityEvent";
import StartAndEndTime from "../../../Types/Time/StartAndEndTime";
import SecurityEventService from "../../Services/SecurityEventService";
import ClickhouseReadResult from "../AnalyticsDatabase/ClickhouseReadResult";
import {
  getClickhouseClusterName,
  getClickhouseDatabaseName,
  getStorageTableName,
} from "../AnalyticsDatabase/ClusterConfig";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import { isSecurityEventTimeKept } from "./SecurityEventRow";
import {
  MAX_WATCHLIST_BYTES_PER_PARAMETER,
  getWatchlistValueUrlBytes,
} from "./Watchlists/SecurityWatchlistMatch";

// The most ids one read looks up.
export const SECURITY_EVENT_DEDUPE_CHUNK_SIZE: number = 1000;
/*
 * The most room one read's ids take in the request URL. They go as one
 * parameter, URL-encoded, and ClickHouse refuses one longer than 128 KiB
 * (http_max_field_value_size): 1,000 content hashes take about 82 KB, but
 * ids are the source's own and can be longer.
 */
export const SECURITY_EVENT_DEDUPE_MAX_CHUNK_ID_BYTES: number =
  MAX_WATCHLIST_BYTES_PER_PARAMETER;
// How long one lookup, every read of it, may take.
export const SECURITY_EVENT_DEDUPE_TIME_LIMIT_MS: number = 2 * 60 * 1000;
// How long one read may take.
export const SECURITY_EVENT_DEDUPE_READ_TIME_LIMIT_IN_SECONDS: number = 30;
/*
 * How far either side of where a record's copy should be it is looked for:
 * two ways of reading one record can write its time a little differently (a
 * Graph sign-in to the second, its Azure export to the ten-millionth).
 */
export const SECURITY_EVENT_DEDUPE_TIME_SLACK_MS: number = 60 * 1000;
/*
 * The most stretches of time one read names. Each is two parameters, and
 * a request carries at most 1,000 (http_max_fields): past this, the
 * closest stretches are read as one, with what lies between them.
 */
export const SECURITY_EVENT_DEDUPE_MAX_TIME_RANGES_PER_READ: number = 32;
/*
 * How far back a copy of a record ahead of the clock is looked for. A row
 * stamps an event more than an hour ahead with when it was stored
 * (isSecurityEventTimeKept), so a source whose clock runs ahead may have
 * had an earlier read of the record stored at that read's time: a poll's
 * overlap reads it again within minutes.
 */
export const SECURITY_EVENT_DEDUPE_AHEAD_OF_CLOCK_LOOKBACK_MS: number =
  2 * 60 * 60 * 1000;

/*
 * The ids to look up, and where each one's stored copy can be by its time.
 * An id `storedBetween` does not name is looked for across everything the
 * project keeps.
 */
export interface SecurityEventDedupeLookup {
  ids: Array<string>;
  storedBetween: Map<string, StartAndEndTime>;
}

// One read of a lookup: its ids, and the stretches of time it reads (none: all of them).
export interface SecurityEventDedupeRead {
  ids: Array<string>;
  timeRanges: Array<StartAndEndTime>;
}

/*
 * The lookup ran out of time. Says "timed out", which the poller reads as
 * a window too heavy for one run, and narrows the next window.
 */
export class SecurityEventDedupeTimeoutError extends Error {
  public constructor(message: string) {
    super(message);
    this.name = "SecurityEventDedupeTimeoutError";
  }
}

function readDate(value: unknown): Date | null {
  if (value === null || value === undefined) {
    return null;
  }

  const date: Date =
    value instanceof Date ? value : new Date(value as string | number);

  return Number.isNaN(date.getTime()) ? null : date;
}

/*
 * Stretches sorted by start, overlapping ones read as one, and no more than
 * `max` of them: past it, the stretches with the least time between them
 * are read as one, so what is read beside them is as little as can be.
 */
export function mergeTimeRanges(
  ranges: Array<StartAndEndTime>,
  max: number = SECURITY_EVENT_DEDUPE_MAX_TIME_RANGES_PER_READ,
): Array<StartAndEndTime> {
  const sorted: Array<StartAndEndTime> = [...ranges].sort(
    (a: StartAndEndTime, b: StartAndEndTime): number => {
      return a.startTime.getTime() - b.startTime.getTime();
    },
  );
  const merged: Array<StartAndEndTime> = [];

  for (const range of sorted) {
    const last: StartAndEndTime | undefined = merged[merged.length - 1];

    if (last && range.startTime.getTime() <= last.endTime.getTime()) {
      if (range.endTime.getTime() > last.endTime.getTime()) {
        last.endTime = range.endTime;
      }

      continue;
    }

    merged.push({ startTime: range.startTime, endTime: range.endTime });
  }

  if (merged.length <= max) {
    return merged;
  }

  // Kept apart: the max - 1 widest gaps. Every other gap is read through.
  const keptGaps: Set<number> = new Set(
    merged
      .slice(0, -1)
      .map((range: StartAndEndTime, index: number): [number, number] => {
        return [
          index,
          merged[index + 1]!.startTime.getTime() - range.endTime.getTime(),
        ];
      })
      .sort((a: [number, number], b: [number, number]): number => {
        return b[1] - a[1] || a[0] - b[0];
      })
      .slice(0, Math.max(0, max - 1))
      .map((gap: [number, number]): number => {
        return gap[0];
      }),
  );

  const limited: Array<StartAndEndTime> = [];
  let current: StartAndEndTime = { ...merged[0]! };

  for (let index: number = 1; index < merged.length; index++) {
    if (keptGaps.has(index - 1)) {
      limited.push(current);
      current = { ...merged[index]! };
    } else {
      current.endTime = merged[index]!.endTime;
    }
  }

  limited.push(current);

  return limited;
}

/*
 * Which stored eventUids already exist for one source in one project.
 *
 * ClickHouse does not deduplicate eventUid, so every way that stores a
 * source's records looks up before it inserts, under a per-source lock.
 * This is a correctness lookup, not a dashboard query: a partial result on
 * timeout or a lagging replica would create duplicates, so it reads every
 * replica and fails closed on an unavailable shard. Shared by the Security
 * Event Connections poller and its connection test, for every provider
 * including Google SecOps, so the two cannot drift.
 *
 * READ BY TIME, NOT ACROSS EVERYTHING KEPT (#12238). The table is sorted by
 * project and time, and eventUid has only a bloom filter, which skips
 * nothing when a read asks for a thousand ids at once. A read with no time
 * in it read every event the project keeps, from every source, on every
 * replica - for every thousand ids of every poll - until it timed out, and
 * then the source stopped importing for good. Each id is now looked for
 * where its copy can be (lookupOf): around its record's time, which a copy
 * stored before has too, or over the stretch its producer says its copy
 * can be in (NormalizedSecurityEvent.storedTimeRange). Only an id whose
 * copy can have any time - its record has none of its own, or one a row
 * does not keep - is looked for across everything the project keeps.
 */
export default class SecurityEventDedupe {
  /*
   * Where a stored copy of this event's record can be by its time, or null
   * when it can be anywhere the project keeps.
   *
   *   - around `time`: a copy stored before has the time this one does;
   *   - over the event's storedTimeRange too, when its producer gives one,
   *     and up to `now` when another way may have stored its copy stamped
   *     with when it stored it (storedUntilNow: Cloud audit logs), or the
   *     caller knows a stretch of its own (alsoStoredBetween: a telemetry
   *     scan's window);
   *   - from SECURITY_EVENT_DEDUPE_AHEAD_OF_CLOCK_LOOKBACK_MS ago when any
   *     of that is ahead of the clock;
   *   - anywhere when its storedTimeRange is null, or `time` is one a row
   *     does not keep (no date, too old, too far ahead): its copy was
   *     stamped with when it was stored, on each read.
   */
  public static getStoredTimeRange(
    event: NormalizedSecurityEvent,
    options: {
      now: Date;
      storedUntilNow?: boolean | undefined;
      alsoStoredBetween?: StartAndEndTime | undefined;
    },
  ): StartAndEndTime | null {
    const time: Date | null = readDate(event.time);
    const nowMs: number = options.now.getTime();

    if (
      !time ||
      event.storedTimeRange === null ||
      !isSecurityEventTimeKept(time, options.now)
    ) {
      return null;
    }

    let startMs: number = time.getTime();
    let endMs: number = startMs;

    for (const range of [event.storedTimeRange, options.alsoStoredBetween]) {
      if (range === undefined) {
        continue;
      }

      const from: Date | null = readDate(range?.startTime);
      const to: Date | null = readDate(range?.endTime);

      // A stretch nobody can read says nothing of where the copy is.
      if (!from || !to) {
        return null;
      }

      startMs = Math.min(startMs, from.getTime(), to.getTime());
      endMs = Math.max(endMs, from.getTime(), to.getTime());
    }

    if (options.storedUntilNow) {
      endMs = Math.max(endMs, nowMs);
    }

    // A copy may have had a time ahead of the clock, which a row stamps with when it was stored.
    if (endMs > nowMs + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS) {
      startMs = Math.min(
        startMs,
        nowMs - SECURITY_EVENT_DEDUPE_AHEAD_OF_CLOCK_LOOKBACK_MS,
      );
    }

    return {
      startTime: new Date(startMs - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
      endTime: new Date(endMs + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
    };
  }

  /*
   * What to look up for these events: each record's id and the ids it may
   * have been stored under before (eventUidAliases), once each in their
   * order, and where each one's copy can be (getStoredTimeRange). An id two
   * events share is looked for where either's copy can be.
   */
  public static lookupOf(
    events: Array<NormalizedSecurityEvent>,
    options?: {
      now?: Date | undefined;
      storedUntilNow?: boolean | undefined;
      alsoStoredBetween?:
        | ((event: NormalizedSecurityEvent) => StartAndEndTime | undefined)
        | undefined;
    },
  ): SecurityEventDedupeLookup {
    const now: Date = options?.now || OneUptimeDate.getCurrentDate();
    const ids: Array<string> = [];
    const seen: Set<string> = new Set();
    const anywhere: Set<string> = new Set();
    const storedBetween: Map<string, StartAndEndTime> = new Map();

    for (const event of events) {
      const range: StartAndEndTime | null =
        SecurityEventDedupe.getStoredTimeRange(event, {
          now,
          storedUntilNow: options?.storedUntilNow,
          alsoStoredBetween: options?.alsoStoredBetween?.(event),
        });
      const uids: Array<string> = [
        event.eventUid,
        ...(event.eventUidAliases || []).filter((alias: string): boolean => {
          return typeof alias === "string" && alias.length > 0;
        }),
      ];

      for (const uid of uids) {
        if (!seen.has(uid)) {
          seen.add(uid);
          ids.push(uid);
        }

        if (range === null) {
          anywhere.add(uid);
          storedBetween.delete(uid);
          continue;
        }

        if (anywhere.has(uid)) {
          continue;
        }

        const known: StartAndEndTime | undefined = storedBetween.get(uid);

        storedBetween.set(
          uid,
          known
            ? {
                startTime: new Date(
                  Math.min(
                    known.startTime.getTime(),
                    range.startTime.getTime(),
                  ),
                ),
                endTime: new Date(
                  Math.max(known.endTime.getTime(), range.endTime.getTime()),
                ),
              }
            : range,
        );
      }
    }

    return { ids, storedBetween };
  }

  /*
   * The reads a lookup makes. Ids with a stretch are read in time order,
   * a thousand at a time, each read naming the stretches of its ids
   * (mergeTimeRanges), so together they read the batch's time span; the
   * rest a thousand at a time across everything the project keeps. No read
   * sends more than SECURITY_EVENT_DEDUPE_MAX_CHUNK_ID_BYTES of ids.
   */
  public static planReads(
    ids: Array<string>,
    storedBetween?: Map<string, StartAndEndTime> | undefined,
  ): Array<SecurityEventDedupeRead> {
    const unique: Array<string> = Array.from(new Set(ids));
    const timed: Array<{ id: string; range: StartAndEndTime }> = [];
    const anywhere: Array<string> = [];

    for (const id of unique) {
      const range: StartAndEndTime | undefined = storedBetween?.get(id);
      const from: Date | null = readDate(range?.startTime);
      const to: Date | null = readDate(range?.endTime);

      if (from && to && from.getTime() <= to.getTime()) {
        timed.push({ id, range: { startTime: from, endTime: to } });
      } else {
        anywhere.push(id);
      }
    }

    timed.sort(
      (
        a: { id: string; range: StartAndEndTime },
        b: { id: string; range: StartAndEndTime },
      ): number => {
        return (
          a.range.startTime.getTime() - b.range.startTime.getTime() ||
          a.range.endTime.getTime() - b.range.endTime.getTime()
        );
      },
    );

    const reads: Array<SecurityEventDedupeRead> = [];

    for (const chunk of SecurityEventDedupe.chunk(timed)) {
      reads.push({
        ids: chunk.map((entry: { id: string }): string => {
          return entry.id;
        }),
        timeRanges: mergeTimeRanges(
          chunk.map((entry: { range: StartAndEndTime }): StartAndEndTime => {
            return entry.range;
          }),
        ),
      });
    }

    for (const chunk of SecurityEventDedupe.chunk(
      anywhere.map((id: string): { id: string } => {
        return { id };
      }),
    )) {
      reads.push({
        ids: chunk.map((entry: { id: string }): string => {
          return entry.id;
        }),
        timeRanges: [],
      });
    }

    return reads;
  }

  // One read's statement: every replica, the source's ids, within its stretches of time.
  public static buildReadStatement(data: {
    projectId: ObjectID;
    vendorName: string;
    productName: string;
    read: SecurityEventDedupeRead;
    // Each copy's time as well, to the millisecond (findExistingEventUids' storedAt).
    withStoredAt?: boolean | undefined;
  }): Statement {
    const statement: Statement = SQL`SELECT DISTINCT eventUid`;

    if (data.withStoredAt) {
      statement.append(", toUnixTimestamp64Milli(time) AS storedAtMs");
    }

    statement.append(SQL` FROM clusterAllReplicas(
        ${{ type: TableColumnType.Text, value: getClickhouseClusterName() }},
        ${{ type: TableColumnType.Text, value: getClickhouseDatabaseName() }},
        ${{ type: TableColumnType.Text, value: getStorageTableName(SecurityEventService.model.tableName) }}
      ) WHERE projectId = ${{ type: TableColumnType.ObjectID, value: data.projectId }}
        AND vendorName = ${{ type: TableColumnType.Text, value: data.vendorName }}
        AND productName = ${{ type: TableColumnType.Text, value: data.productName }}`);

    if (data.read.timeRanges.length > 0) {
      statement.append(" AND (");

      data.read.timeRanges.forEach(
        (range: StartAndEndTime, index: number): void => {
          if (index > 0) {
            statement.append(" OR ");
          }

          statement.append(
            SQL`(time >= ${{ type: TableColumnType.DateTime64, value: range.startTime }} AND time <= ${{ type: TableColumnType.DateTime64, value: range.endTime }})`,
          );
        },
      );

      statement.append(")");
    }

    statement.append(
      SQL` AND eventUid IN ${{ type: TableColumnType.ArrayText, value: data.read.ids }}`,
    );

    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds:
          SECURITY_EVENT_DEDUPE_READ_TIME_LIMIT_IN_SECONDS,
        timeoutOverflowMode: "throw",
        boundScanMemory: true,
        additionalSettings: { skip_unavailable_shards: 0 },
      }),
    );

    return statement;
  }

  public static async findExistingEventUids(data: {
    projectId: ObjectID;
    vendorName: string;
    productName: string;
    ids: Array<string>;
    // Where each id's copy can be by its time (lookupOf); an id it does not name, anywhere.
    storedBetween?: Map<string, StartAndEndTime> | undefined;
    /*
     * Called before each read after the first: a caller holding a lock
     * that is not kept on a timer keeps it here (Semaphore.keepLock), so a
     * long lookup cannot outlive it.
     */
    keepLock?: (() => Promise<void>) | undefined;
    /*
     * Filled, when given, with each time an id found was stored at: for a
     * caller that holds an id several records shared to each record's own
     * time (SecurityEventStoreOnce.isStoredAlready, #12484).
     */
    storedAt?: Map<string, Array<Date>> | undefined;
  }): Promise<Set<string>> {
    const existing: Set<string> = new Set();
    const startedMs: number = Date.now();
    const reads: Array<SecurityEventDedupeRead> = SecurityEventDedupe.planReads(
      data.ids,
      data.storedBetween,
    );

    for (let index: number = 0; index < reads.length; index++) {
      if (Date.now() - startedMs >= SECURITY_EVENT_DEDUPE_TIME_LIMIT_MS) {
        throw SecurityEventDedupe.timedOut();
      }

      if (index > 0 && data.keepLock) {
        await data.keepLock();
      }

      const statement: Statement = SecurityEventDedupe.buildReadStatement({
        projectId: data.projectId,
        vendorName: data.vendorName,
        productName: data.productName,
        read: reads[index]!,
        withStoredAt: Boolean(data.storedAt),
      });

      let result: ResponseJSON<JSONObject>;

      try {
        const response: ResultSet<"JSON"> =
          await SecurityEventService.executeQuery(statement);
        result = await response.json<JSONObject>();
      } catch (error) {
        if (ClickhouseReadResult.isTimeLimitError(error)) {
          throw SecurityEventDedupe.timedOut();
        }

        throw error;
      }

      for (const row of result.data) {
        if (typeof row["eventUid"] !== "string") {
          continue;
        }

        existing.add(row["eventUid"]);

        // An Int64, which ClickHouse's JSON quotes.
        const storedAtMs: number =
          typeof row["storedAtMs"] === "string" &&
          row["storedAtMs"].trim() !== ""
            ? Number(row["storedAtMs"])
            : typeof row["storedAtMs"] === "number"
              ? row["storedAtMs"]
              : NaN;

        if (data.storedAt && Number.isFinite(storedAtMs)) {
          const times: Array<Date> = data.storedAt.get(row["eventUid"]) || [];

          times.push(new Date(storedAtMs));
          data.storedAt.set(row["eventUid"], times);
        }
      }
    }

    return existing;
  }

  private static timedOut(): SecurityEventDedupeTimeoutError {
    return new SecurityEventDedupeTimeoutError(
      "Checking which of these records are already stored timed out. A smaller time range checks fewer records at once.",
    );
  }

  // Consecutive entries, at most a read's worth of ids each.
  private static chunk<T extends { id: string }>(
    entries: Array<T>,
  ): Array<Array<T>> {
    const chunks: Array<Array<T>> = [];
    let current: Array<T> = [];
    let bytes: number = 0;

    for (const entry of entries) {
      const entryBytes: number = getWatchlistValueUrlBytes(entry.id);

      if (
        current.length > 0 &&
        (current.length >= SECURITY_EVENT_DEDUPE_CHUNK_SIZE ||
          bytes + entryBytes > SECURITY_EVENT_DEDUPE_MAX_CHUNK_ID_BYTES)
      ) {
        chunks.push(current);
        current = [];
        bytes = 0;
      }

      current.push(entry);
      bytes += entryBytes;
    }

    if (current.length > 0) {
      chunks.push(current);
    }

    return chunks;
  }
}
