import ObjectID from "../../Types/ObjectID";
import { JSONArray, JSONObject } from "../../Types/JSON";
import MonitorPausedBy, {
  MonitorPausedByUtil,
} from "../../Types/Monitor/MonitorPausedBy";
import {
  MonitorUptimeDailyAggregate,
  UptimeDailyAggregate,
  UptimeDayBucket,
  UptimeStatusDuration,
} from "../../Types/StatusPage/UptimeDailyAggregate";
import UptimePrecision from "../../Types/StatusPage/UptimePrecision";
import UptimeUtil from "../Uptime/UptimeUtil";
import moment from "moment-timezone";

/*
 * The zone buckets are cut in when nobody said otherwise. The server's SQL
 * has always defaulted to it, so an aggregate without a zone is a UTC one.
 */
export const DEFAULT_UPTIME_AGGREGATE_TIMEZONE: string = "UTC";

/*
 * What a monitor's day buckets add up to: the seconds something was recorded
 * for it, and how many of those were spent in a downtime status.
 */
export interface UptimeDailyAggregateTotals {
  coveredSeconds: number;
  downtimeSeconds: number;
}

/*
 * Wire format for the uptime aggregate.
 *
 * Deliberately PLAIN: ISO strings and id strings, not this codebase's typed
 * JSON envelopes ({ _type: "DateTime", value: ... }).
 *
 * The envelopes are what made the thing this replaces unshippable. One
 * MonitorStatusTimeline row serializes to ~431 bytes almost entirely of
 * envelope, so the 254,550 rows a real status page matched in its 60-day
 * window came to ~105 MB - into a response held in a 500-entry in-memory
 * cache on the hottest public endpoint. The aggregate's whole purpose is to
 * be small, and wrapping every number in an envelope would give most of that
 * back.
 *
 * Both directions live here so the encoding is defined once. The client
 * parses with fromJSON; nothing should hand-roll either half.
 */
export default class UptimeDailyAggregateUtil {
  public static toJSON(aggregate: UptimeDailyAggregate): JSONObject {
    return {
      monitors: aggregate.monitors.map(
        (monitor: MonitorUptimeDailyAggregate): JSONObject => {
          return {
            monitorId: monitor.monitorId.toString(),
            buckets: UptimeDailyAggregateUtil.bucketsToJSON(monitor.buckets),
          };
        },
      ) as JSONArray,
      isComplete: aggregate.isComplete,
      completeFrom: aggregate.completeFrom
        ? aggregate.completeFrom.toISOString()
        : null,
      timezone: UptimeDailyAggregateUtil.getTimezone(aggregate),
    };
  }

  /*
   * Day buckets in the wire format: ISO strings and id strings. A monitor
   * group's buckets (MonitorGroupUptimeDailyAggregateUtil) are written the
   * same way, so both read back through bucketsFromJSON.
   */
  public static bucketsToJSON(buckets: Array<UptimeDayBucket>): JSONArray {
    return buckets.map((bucket: UptimeDayBucket): JSONObject => {
      const json: JSONObject = {
        bucketStart: bucket.bucketStart.toISOString(),
        bucketEnd: bucket.bucketEnd.toISOString(),
        daySeconds: bucket.daySeconds,
        coveredSeconds: bucket.coveredSeconds,
        statusDurations: bucket.statusDurations.map(
          (duration: UptimeStatusDuration): JSONObject => {
            return {
              monitorStatusId: duration.monitorStatusId.toString(),
              seconds: duration.seconds,
            };
          },
        ),
      };

      /*
       * Written only for a day monitoring was off in, so the payload of a
       * page whose monitors were on every day stays as small as it was.
       */
      if (bucket.monitoringOffSeconds && bucket.monitoringOffSeconds > 0) {
        json["monitoringOffSeconds"] = bucket.monitoringOffSeconds;
      }

      // And, of it, the time a pause left out, with what paused it (#11433).
      if (bucket.pausedSeconds && bucket.pausedSeconds > 0 && bucket.pausedBy) {
        json["pausedSeconds"] = bucket.pausedSeconds;
        json["pausedBy"] = bucket.pausedBy;
      }

      // On a page measured during service hours (#1599): 0 is a closed day.
      if (bucket.serviceSeconds !== undefined) {
        json["serviceSeconds"] = bucket.serviceSeconds;
      }

      return json;
    });
  }

  /*
   * Day buckets from the wire format. Total: anything that is not a list
   * reads as no buckets, and a bucket with a date it cannot read, or a
   * duration with no status, is skipped.
   */
  public static bucketsFromJSON(rawBuckets: unknown): Array<UptimeDayBucket> {
    const buckets: Array<UptimeDayBucket> = [];

    if (!Array.isArray(rawBuckets)) {
      return buckets;
    }

    for (const rawBucket of rawBuckets) {
      if (!rawBucket || typeof rawBucket !== "object") {
        continue;
      }

      const bucket: JSONObject = rawBucket as JSONObject;

      const bucketStart: Date = new Date(bucket["bucketStart"] as string);
      const bucketEnd: Date = new Date(bucket["bucketEnd"] as string);

      if (
        Number.isNaN(bucketStart.getTime()) ||
        Number.isNaN(bucketEnd.getTime())
      ) {
        continue;
      }

      const rawDurations: unknown = bucket["statusDurations"];
      const statusDurations: Array<UptimeStatusDuration> = [];

      if (Array.isArray(rawDurations)) {
        for (const rawDuration of rawDurations) {
          const duration: JSONObject = (rawDuration || {}) as JSONObject;
          const statusId: unknown = duration["monitorStatusId"];

          if (typeof statusId !== "string" || !statusId) {
            continue;
          }

          statusDurations.push({
            monitorStatusId: new ObjectID(statusId),
            seconds: Number(duration["seconds"]) || 0,
          });
        }
      }

      const parsed: UptimeDayBucket = {
        bucketStart: bucketStart,
        bucketEnd: bucketEnd,
        daySeconds: Number(bucket["daySeconds"]) || 0,
        coveredSeconds: Number(bucket["coveredSeconds"]) || 0,
        statusDurations: statusDurations,
      };

      // A day monitoring was off in (issue #7112); absent reads as none.
      const monitoringOffSeconds: number =
        Number(bucket["monitoringOffSeconds"]) || 0;

      if (monitoringOffSeconds > 0) {
        parsed.monitoringOffSeconds = monitoringOffSeconds;

        /*
         * Of it, the time a pause left out (#11433): never more than the
         * time off it is part of, and only with what paused it.
         */
        const pausedSeconds: number = Math.min(
          Number(bucket["pausedSeconds"]) || 0,
          monitoringOffSeconds,
        );
        const pausedBy: MonitorPausedBy | null = MonitorPausedByUtil.fromValue(
          bucket["pausedBy"],
        );

        if (pausedSeconds > 0 && pausedBy) {
          parsed.pausedSeconds = pausedSeconds;
          parsed.pausedBy = pausedBy;
        }
      }

      // A closed day says 0, and a page measured around the clock nothing.
      const serviceSeconds: unknown = bucket["serviceSeconds"];

      if (typeof serviceSeconds === "number" && serviceSeconds >= 0) {
        parsed.serviceSeconds = serviceSeconds;
      }

      buckets.push(parsed);
    }

    return buckets;
  }

  /**
   * The zone an aggregate's day buckets were cut in: the one it says, when
   * that is a zone moment knows, and UTC otherwise.
   *
   * Never the viewer's own zone. Falling back to "local" is exactly the
   * mismatch this field exists to remove - bars drawn on one set of day
   * boundaries and painted from buckets cut on another.
   */
  public static getTimezone(
    aggregate: UptimeDailyAggregate | undefined | null,
  ): string {
    const timezone: unknown = aggregate?.timezone;

    if (UptimeDailyAggregateUtil.isValidTimezone(timezone)) {
      return timezone as string;
    }

    return DEFAULT_UPTIME_AGGREGATE_TIMEZONE;
  }

  public static isValidTimezone(timezone: unknown): boolean {
    return (
      typeof timezone === "string" &&
      timezone.trim() !== "" &&
      moment.tz.zone(timezone) !== null
    );
  }

  /**
   * Parse the wire format.
   *
   * Total by design: a missing or malformed aggregate comes back as an empty
   * one rather than throwing. A status page that cannot parse its bars should
   * render them as "no data", which is honest, rather than failing to render
   * at all or - worse - falling back to something that looks like uptime.
   */
  public static fromJSON(
    json: JSONObject | undefined | null,
  ): UptimeDailyAggregate {
    const empty: UptimeDailyAggregate = {
      monitors: [],
      isComplete: true,
      completeFrom: null,
      timezone: DEFAULT_UPTIME_AGGREGATE_TIMEZONE,
    };

    if (!json || typeof json !== "object") {
      return empty;
    }

    const rawMonitors: unknown = json["monitors"];

    if (!Array.isArray(rawMonitors)) {
      return empty;
    }

    const monitors: Array<MonitorUptimeDailyAggregate> = [];

    for (const rawMonitor of rawMonitors) {
      const monitor: JSONObject = rawMonitor as JSONObject;
      const monitorId: unknown = monitor["monitorId"];

      if (typeof monitorId !== "string" || !monitorId) {
        continue;
      }

      monitors.push({
        monitorId: new ObjectID(monitorId),
        buckets: UptimeDailyAggregateUtil.bucketsFromJSON(monitor["buckets"]),
      });
    }

    const completeFromRaw: unknown = json["completeFrom"];
    let completeFrom: Date | null = null;

    if (typeof completeFromRaw === "string" && completeFromRaw) {
      const parsed: Date = new Date(completeFromRaw);

      if (!Number.isNaN(parsed.getTime())) {
        completeFrom = parsed;
      }
    }

    return {
      monitors: monitors,
      /*
       * Absent means complete. An older server that does not send the field
       * has no cap in this path either, so treating it as incomplete would
       * grey out every bar on a perfectly healthy page.
       */
      isComplete: json["isComplete"] !== false,
      completeFrom: completeFrom,
      /*
       * Absent or unrecognised means UTC: a server that predates the field
       * cut its buckets in UTC, and drawing them on any other day boundaries
       * would pair every bar with the wrong reading.
       */
      timezone: UptimeDailyAggregateUtil.isValidTimezone(json["timezone"])
        ? (json["timezone"] as string)
        : DEFAULT_UPTIME_AGGREGATE_TIMEZONE,
    };
  }

  /**
   * The window the server actually bucketed: from the earliest bucket's
   * start (the window start, clipped) to the latest bucket's end (the
   * server's "now" when it built the payload). Null when there are no
   * buckets at all.
   *
   * A strip painted from these buckets must be drawn over THIS window, not
   * over one the browser works out for itself, or its first and last bars
   * can have no bucket and be painted as no data:
   *
   *   - The server's window is exactly N x 24 hours (its process runs in
   *     UTC). The browser's "N days ago" is N calendar days in the
   *     VISITOR's zone, an hour longer or shorter whenever a DST change
   *     falls in the window - enough, for an hour each day, to add a UTC day
   *     in front of the first bucket or to drop the first bucket.
   *
   *   - The payload is cached for 15 s and refetched every minute, and the
   *     visitor's clock can be wrong. Just after UTC midnight the browser
   *     already draws the new day while the newest bucket is still
   *     yesterday's, and today's bar - the one that was grey in the first
   *     place - has nothing to be painted from.
   *
   * Every monitor gets the same bucket grid (the SQL cross-joins monitors
   * with buckets), so one window serves every strip on the page.
   */
  public static getWindow(
    aggregate: UptimeDailyAggregate | undefined | null,
  ): { startDate: Date; endDate: Date } | null {
    let startTime: number | null = null;
    let endTime: number | null = null;

    for (const monitor of aggregate?.monitors || []) {
      for (const bucket of monitor.buckets) {
        const bucketStart: number = bucket.bucketStart.getTime();
        const bucketEnd: number = bucket.bucketEnd.getTime();

        if (startTime === null || bucketStart < startTime) {
          startTime = bucketStart;
        }

        if (endTime === null || bucketEnd > endTime) {
          endTime = bucketEnd;
        }
      }
    }

    if (startTime === null || endTime === null || endTime < startTime) {
      return null;
    }

    return { startDate: new Date(startTime), endDate: new Date(endTime) };
  }

  /**
   * The buckets for one monitor, or an empty list.
   */
  public static getBucketsForMonitor(
    aggregate: UptimeDailyAggregate | undefined | null,
    monitorId: ObjectID | string,
  ): Array<UptimeDayBucket> {
    if (!aggregate) {
      return [];
    }

    const wanted: string = monitorId.toString();

    const monitor: MonitorUptimeDailyAggregate | undefined =
      aggregate.monitors.find((m: MonitorUptimeDailyAggregate) => {
        return m.monitorId.toString() === wanted;
      });

    return monitor ? monitor.buckets : [];
  }

  /**
   * Covered and downtime seconds over a monitor's day buckets.
   *
   * The server's uptime report reads its downtime from here, and its
   * percentage through getUptimePercent below, so the two figures on a
   * report row are always measured over the same seconds.
   *
   * A bucket's downtime is capped at its coverage: a bucket cannot be down
   * for longer than it was watched.
   */
  public static getTotals(data: {
    buckets: Array<UptimeDayBucket>;
    downtimeMonitorStatusIds: Array<ObjectID | string>;
  }): UptimeDailyAggregateTotals {
    const downtimeIds: Set<string> = new Set<string>(
      data.downtimeMonitorStatusIds.map((id: ObjectID | string): string => {
        return id.toString();
      }),
    );

    let coveredSeconds: number = 0;
    let downtimeSeconds: number = 0;

    for (const bucket of data.buckets) {
      if (!(bucket.coveredSeconds > 0)) {
        continue;
      }

      coveredSeconds += bucket.coveredSeconds;

      let downtimeInBucket: number = 0;

      for (const duration of bucket.statusDurations) {
        if (
          duration.seconds > 0 &&
          downtimeIds.has(duration.monitorStatusId.toString())
        ) {
          downtimeInBucket += duration.seconds;
        }
      }

      downtimeSeconds += Math.min(downtimeInBucket, bucket.coveredSeconds);
    }

    return {
      coveredSeconds: coveredSeconds,
      downtimeSeconds: downtimeSeconds,
    };
  }

  /**
   * A monitor's uptime percentage over its day buckets, or null when the
   * buckets cover no time at all.
   *
   * This is the figure shown next to the bars, and it has to come from the
   * same place the bars do. It used to be computed from the timeline rows
   * the page receives, which arrive under a 10,000 row cap across every
   * monitor on the page. On a page with a flapping monitor that is a few
   * days of a sixty day window, so the percentage only saw those days: one
   * status page read 99.876% for a monitor whose sixty days, measured from
   * the buckets, were 99.667%. The server's uptime report and uptime API
   * read it for the same reason.
   *
   * Downtime over the seconds actually COVERED, not over the window: a
   * monitor younger than the window is measured from its first reading, as
   * UptimeUtil.getTotalDowntimeInSeconds measures it from its first event.
   * Clamped to [0, 100], then rounded down to the precision the way every
   * other uptime figure is - by the same function a merged figure from
   * MonitorStatusTimelineService.getMergedDowntimeSeconds is read with.
   */
  public static getUptimePercent(data: {
    buckets: Array<UptimeDayBucket>;
    downtimeMonitorStatusIds: Array<ObjectID | string>;
    precision: UptimePrecision;
  }): number | null {
    const totals: UptimeDailyAggregateTotals =
      UptimeDailyAggregateUtil.getTotals({
        buckets: data.buckets,
        downtimeMonitorStatusIds: data.downtimeMonitorStatusIds,
      });

    return UptimeUtil.calculateUptimePercentOfCoveredSeconds({
      coveredSeconds: totals.coveredSeconds,
      downtimeSeconds: totals.downtimeSeconds,
      precision: data.precision,
    });
  }
}
