/*
 * Per-monitor, per-day status durations for the status-page uptime bars.
 *
 * WHY THIS TYPE EXISTS
 *
 * The bars used to be painted from raw MonitorStatusTimeline rows shipped to
 * the browser under a single `limit: LIMIT_MAX` (10,000) across EVERY monitor
 * on the page, sorted `startsAt DESC`.
 *
 * That cap is a silent, history-destroying bound. Measured on a real status
 * page: 254,550 rows matched the 60-day window and 10,000 came back - 3.9%.
 * The oldest surviving row started four days before the request, so 56 of the
 * 60 bars were painted from data that had been dropped.
 *
 * Worse, the cap is GLOBAL across monitors and the sort is newest-first, so a
 * few high-churn monitors starve the quiet ones out of the result set
 * entirely. On the page that reported this, three flapping monitors held
 * 9,995 of the 10,000 slots. A quiet, healthy monitor's covering row has an
 * OLD `startsAt` and therefore sorts last - so the healthier a monitor is,
 * the more likely it is to lose its whole history to a noisy neighbour.
 *
 * Shipping more rows cannot fix it. One row serializes to ~431 bytes in this
 * codebase's typed JSON, so 254,550 rows is ~105 MB - into a response that is
 * held in a 500-entry in-memory cache on the hottest public endpoint, and
 * then filtered per-bar on the client's main thread.
 *
 * So the server sends DURATIONS instead of rows. The size is structural -
 * O(monitors x days x statuses) - rather than O(status transitions), and it
 * cannot be blown up by a flapping monitor.
 */

import MonitorPausedBy from "../Monitor/MonitorPausedBy";
import ObjectID from "../ObjectID";

/**
 * Seconds spent in one monitor status, inside one day bucket.
 */
export interface UptimeStatusDuration {
  monitorStatusId: ObjectID;
  seconds: number;
}

/**
 * One monitor's reading for one day bucket.
 */
export interface UptimeDayBucket {
  /* Start of the bucket, as a UTC instant. */
  bucketStart: Date;

  /* End of the bucket, as a UTC instant. */
  bucketEnd: Date;

  /*
   * Wall-clock seconds in the bucket.
   *
   * NOT hardcoded to 86400. The window's first and last buckets are clipped
   * to the window, and a local calendar day that crosses a DST boundary is
   * genuinely 23 or 25 hours long.
   */
  daySeconds: number;

  /*
   * Seconds of this bucket actually covered by a timeline row.
   *
   * This is the field the whole fix turns on. `coveredSeconds === 0` means
   * "nothing was ever recorded for this day" - the monitor did not exist yet,
   * or there is a hole in the record. Such a day must never be painted as
   * uptime, which is exactly what the old code did by falling through to the
   * status page's `defaultBarColor` (green on 4,642 status pages).
   *
   * `0 < coveredSeconds < daySeconds` is NOT a no-data day. It is a real
   * reading of a shorter interval - the day a monitor was created, say - and
   * its percentage is taken over what was measured.
   */
  coveredSeconds: number;

  /* Seconds spent in each status, summed within the bucket. */
  statusDurations: Array<UptimeStatusDuration>;

  /*
   * Seconds of this bucket nothing checked the monitor because its
   * monitoring was turned off (MonitorStatusTimeline.isMonitoringOff, issue
   * #6480). That time is in no status, so it is NOT in coveredSeconds or the
   * durations: a day with no coverage and some of this is a day monitoring
   * was off, which the bars say (issue #7112), not a day nothing was
   * recorded; a day with both is measured over its checked time and says
   * for how long monitoring was off.
   *
   * A monitor group's: the time at least one of its monitors had monitoring
   * off while none of them was checked.
   *
   * Left out when monitoring was on for the whole bucket, so a payload or a
   * reader from before it reads every bucket as it always did.
   *
   * It holds the time a pause left out too (pausedSeconds), so every reader
   * of it counts that time as it always has.
   */
  monitoringOffSeconds?: number | undefined;

  /*
   * Of monitoringOffSeconds, the time an incident declared by hand or a
   * scheduled maintenance event paused the monitor's checks with no status
   * set for it (MonitorStatusTimeline.pausedBy, issue #11433), rather than
   * its monitoring being turned off. The bars, their name and their dialog
   * say such time is "paused", and why (pausedBy), and keep "monitoring
   * off" for the rest. A monitor group's: the time at least one of its
   * monitors was paused while none of them was checked.
   *
   * Left out, with pausedBy, when nothing paused the monitor that day.
   */
  pausedSeconds?: number | undefined;
  // What paused it that day: an incident, maintenance, or both.
  pausedBy?: MonitorPausedBy | undefined;

  /*
   * Seconds of this bucket inside the page's service hours, on a page whose
   * uptime is measured during them (StatusPage.serviceHours, issue #1599).
   * Everything else the bucket counts is of that time alone. 0 is a day the
   * page counts nothing of: a Sunday, a holiday, or today before it opens.
   * The bars draw such a day as closed - neither up nor down, and not a day
   * without data.
   *
   * Left out on a page measured around the clock, and on the days before
   * anything was recorded of the monitor, which stay days without data.
   */
  serviceSeconds?: number | undefined;
}

/**
 * Every day bucket for one monitor.
 */
export interface MonitorUptimeDailyAggregate {
  monitorId: ObjectID;
  buckets: Array<UptimeDayBucket>;
}

/**
 * The full aggregate for a status page request.
 */
export interface UptimeDailyAggregate {
  monitors: Array<MonitorUptimeDailyAggregate>;

  /*
   * False when the server could not vouch for the whole window.
   *
   * There is no silent cap in the aggregate path, so this is normally true.
   * It exists because a bound that is ever added later must SHOW, not be
   * absorbed into a green bar - which is the failure this whole change is
   * about. When false, `completeFrom` says where the trustworthy data starts
   * and the client renders everything older as no-data rather than guessing.
   */
  isComplete: boolean;

  /*
   * The earliest instant the aggregate can vouch for, when `isComplete` is
   * false. Null when the whole window is covered.
   */
  completeFrom: Date | null;

  /*
   * The IANA zone the day buckets were cut in. Absent means UTC, which is
   * what the server has always used when nobody asked for a zone.
   *
   * A client MUST draw its day bars on these same boundaries. The status page
   * payload is one cached response shared by every visitor, so its buckets
   * are UTC days - but the bars used to be drawn on the VISITOR's local days
   * and a bucket was matched to whichever local day its start fell in. West
   * of UTC that is the previous local day: every bar showed the next day's
   * reading, and today's bar had no reading at all, so it fell back to the
   * capped timeline rows and could come out grey. East of UTC, today's bar
   * had no reading for the first hours of every local day.
   */
  timezone?: string | undefined;
}

/**
 * One monitor group's reading for each day bucket: how long the GROUP spent
 * in each status that day, in the same shape as a monitor's.
 *
 * A group is in the worst status among its monitors recorded at each
 * instant, the page's downtime statuses outranking the rest (see
 * MonitorStatusTimelineService.getMonitorGroupDailyUptimeAggregate). So a
 * bucket's durations add up to its coveredSeconds - the time at least one
 * of the group's monitors was recorded that day - and never to more than
 * the day. Summing every monitor's buckets instead would count an hour two
 * monitors spent Offline as two hours of the group's (issue #6697).
 */
export interface MonitorGroupUptimeDaily {
  monitorGroupId: ObjectID;
  buckets: Array<UptimeDayBucket>;
}

/**
 * Every monitor group's day buckets, for a status page request. Cut on the
 * same day grid, in the same zone, as the monitors' UptimeDailyAggregate,
 * so a group's bars line up with every monitor's.
 */
export interface MonitorGroupUptimeDailyAggregate {
  monitorGroups: Array<MonitorGroupUptimeDaily>;

  /* The IANA zone the day buckets were cut in. Absent means UTC. */
  timezone?: string | undefined;
}
