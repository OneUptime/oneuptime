import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import { EXCEPTION_BASELINE_MINIMUM_WEEKS } from "../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorEvaluation";
import GlobalCache from "../../Infrastructure/GlobalCache";
import { MetricBaselineService } from "../../Services/MetricBaselineService";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../AnalyticsDatabase/QuerySettingsHelper";
import logger from "../Logger";
import MetricHourBaseline from "./MetricHourBaseline";
import CountAnomaly, {
  CountBaselineStats,
  CountBaselineSummary,
} from "./Criteria/CountAnomaly";
import crypto from "crypto";

/*
 * WHAT IS NORMAL FOR A WINDOW OF A LOGS OR TRACES MONITOR.
 *
 * An anomaly condition on a log or span count compares the window with
 * windows of its own length around the same time of the earlier weeks. Logs
 * and spans are too many to read raw, so the windows are folded out of the
 * per-minute rollups (LogCountBaseline, SpanCountBaseline). The idea is the
 * one ExceptionLearnedBaseline reads a monitor's own query with; these are
 * the places it differs, or what it took to keep a busy monitor as it was:
 *
 *   - Earlier weeks only. The hour being judged used to be part of its own
 *     baseline. Once its minutes are a share p of the samples, a change that
 *     lasts can reach at most sqrt((1 - p) / p) standard deviations: three,
 *     at a tenth. So on a 14-day baseline a change of any size stopped firing
 *     at its 14th minute, and a doubling that had lasted half an hour was
 *     caught about one time in five.
 *   - A level that moves (COUNT_BASELINE_LEVEL_SPREAD). That blindness was
 *     also what kept a busy monitor quiet: taking this hour out alone would
 *     about triple its alerts. Two weeks cannot measure how far a rate moves
 *     from one day to the next, and today's level is not in them, so that is
 *     added to the spread they measured. Exceptions do not need this: a
 *     sparse count's range is chance.
 *   - One sample per window, in the window's own unit. A long window's average
 *     varies less than one minute does, and a short window's more. A window
 *     of a minute reads the minutes it always read, and a busy scope's spread
 *     is mostly not chance, so it hardly moves whatever the window's length.
 *   - Empty windows are samples, but only for how low a window can go. A
 *     sparse scope's silence is its normal, so an empty window is not
 *     anomalously low. How high it can go is read from the windows that held
 *     something, or a job that logs 100 lines once an hour would be an outlier
 *     once an hour. A scope that is usually busy and stopped for half an hour
 *     last week did not have a quiet half hour: a week's empty windows count
 *     only as far as every week has as many (getSamples).
 *
 * Silence is only evidence once the monitor's services were reporting, so a
 * week from before that is left out, and a baseline needs two weeks of
 * history. Any severity or status counts as reporting: a service that logged
 * only Information for a month has a baseline of no errors, not none.
 *
 * The result stays a per-minute rate, the unit the criteria judge and word an
 * alert in. Hours and days are read as the rollups hold them: ingest writes
 * UTC text the ClickHouse server stores as written, whatever its zone, so
 * they are UTC hours (MetricBaselineService.computeHourOfWeek). The rollups'
 * views number the week a day behind the code (MetricHourBaseline
 * .toStoredHour), as MetricBaselineHourly's does, so the read names each
 * hour as stored and works a row's hour of the day back from its number.
 * Asked for in the code's numbers, a window found the next weekday's rows,
 * which fall outside it, so its baseline was all zeros, and a Sunday's found
 * no rows at all.
 *
 * A monitor is checked every minute, and the weeks it reads do not change in
 * the hour (#12275). So what a statement read is kept for an hour, under the
 * statement itself, and each check works its answer out of those rows again:
 * the windows move on with the check, and are folded as a read of its own
 * would fold them. A statement names the days and the hours of the week it
 * reads, which move on about once an hour, so an hour of checks of one scope
 * makes one read of the windows, and monitors that ask the same share it. A
 * read is only kept if nothing it read can change within the hour; see
 * readKept. Each statement stops at a search's 45 seconds instead of holding
 * a check until the client's own timeout (getReadSettings).
 */

const MINUTE_IN_MS: number = 60 * 1000;
const HOUR_IN_MS: number = 60 * MINUTE_IN_MS;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;
const WEEK_IN_MS: number = 7 * DAY_IN_MS;

export const COUNT_BASELINE_CACHE_NAMESPACE: string = "count-window-baseline";

/*
 * An hour. The rows a statement read are kept, not what a check made of
 * them, so a check that finds them judges as a read of its own would.
 */
export const COUNT_BASELINE_CACHE_SECONDS: number = 60 * 60;

/*
 * A read is kept only if it reads nothing older than this many days. The
 * rollups drop a day 90 days after it (their TTL), by the server's clock and
 * in its zone, so a day two short of that is still there at the end of the
 * hour, and a read of nothing older answers the same all that hour.
 */
export const COUNT_BASELINE_SETTLED_DAYS: number = 88;

/*
 * How much of each earlier week is read, centred on the time of the window
 * judged: this many windows, so a long one has some around it to compare with,
 * and an hour at the least.
 */
export const COUNT_BASELINE_REACH_IN_WINDOWS: number = 3;

/*
 * How far a rate's level moves from one day to the next, as a share of its
 * center, beyond what two weeks can show. It adds to the measured spread in
 * quadrature, as a variance independent of it, so a busy flat rate reads as
 * this and a rate that is noisy anyway hardly moves. At Medium a window within
 * 12% of normal is therefore normal. This is a judgement, not a measurement:
 * it is where simulated traffic alerts about as often as it did. No real
 * traffic has been measured.
 */
export const COUNT_BASELINE_LEVEL_SPREAD: number = 0.04;

// Windows are numbered from the epoch, here and in the read that groups them.
export interface CountBaselineWeek {
  weeksBack: number;
  firstWindow: number;
  windowCount: number;
}

export interface CountBaselinePlan {
  windowDays: number;
  windowSeconds: number;
  // The minutes each sample is folded from: the window's, rounded up.
  windowMinutes: number;
  // The windows to read, the most recent week first. None when nothing can be.
  weeks: Array<CountBaselineWeek>;
  // The rollup's cells those windows fall in.
  hoursOfWeek: Array<number>;
  firstDay: string;
  lastDay: string;
  // The hour of the week the window judged falls in.
  hourOfWeek: number;
}

export interface CountBaselineWindowRow {
  windowIndex: number;
  count: number;
}

// One earlier week of counts, zeros included.
export interface CountBaselineWeekCounts {
  week: CountBaselineWeek;
  counts: Array<number>;
  // Whether anything the monitor's services sent falls in this week's windows.
  hasRows: boolean;
}

export default class CountWindowBaseline {
  public static getPlan(data: {
    windowEnd: Date;
    windowSeconds: number;
    windowDays?: number | undefined;
  }): CountBaselinePlan {
    const windowDays: number = Math.min(
      data.windowDays || MetricBaselineService.DEFAULT_WINDOW_DAYS,
      MetricBaselineService.MAX_WINDOW_DAYS,
    );
    const windowSeconds: number = Math.max(1, Math.round(data.windowSeconds));
    const windowInMs: number = windowSeconds * 1000;
    const windowMinutes: number = Math.ceil(windowSeconds / 60);
    const sampleInMs: number = windowMinutes * MINUTE_IN_MS;
    const reachInMs: number = Math.min(
      Math.max(COUNT_BASELINE_REACH_IN_WINDOWS * windowInMs, HOUR_IN_MS),
      WEEK_IN_MS,
    );
    const middle: number = data.windowEnd.getTime() - windowInMs / 2;
    const weeks: Array<CountBaselineWeek> = [];

    // A window of a week or more has no earlier week of its own.
    if (windowInMs < WEEK_IN_MS) {
      for (
        let weeksBack: number = 1;
        weeksBack <= Math.floor(windowDays / 7);
        weeksBack++
      ) {
        const center: number = middle - weeksBack * WEEK_IN_MS;
        const firstWindow: number = Math.floor(
          (center - reachInMs / 2) / sampleInMs,
        );
        const endWindow: number = Math.ceil(
          (center + reachInMs / 2) / sampleInMs,
        );

        weeks.push({
          weeksBack,
          firstWindow,
          windowCount: endWindow - firstWindow,
        });
      }
    }

    const plan: CountBaselinePlan = {
      windowDays,
      windowSeconds,
      windowMinutes,
      weeks,
      hoursOfWeek: [],
      firstDay: "",
      lastDay: "",
      hourOfWeek: MetricBaselineService.computeHourOfWeek(new Date(middle)),
    };

    const newest: CountBaselineWeek | undefined = weeks[0];
    const oldest: CountBaselineWeek | undefined = weeks[weeks.length - 1];

    if (!newest || !oldest) {
      return plan;
    }

    const hoursOfWeek: Set<number> = new Set<number>();
    const reachEnd: number =
      (newest.firstWindow + newest.windowCount) * sampleInMs;

    for (
      let hour: number =
        Math.floor((newest.firstWindow * sampleInMs) / HOUR_IN_MS) * HOUR_IN_MS;
      hour < reachEnd;
      hour += HOUR_IN_MS
    ) {
      hoursOfWeek.add(MetricBaselineService.computeHourOfWeek(new Date(hour)));
    }

    return {
      ...plan,
      hoursOfWeek: Array.from(hoursOfWeek),
      firstDay: CountWindowBaseline.toDayText(oldest.firstWindow * sampleInMs),
      lastDay: CountWindowBaseline.toDayText(reachEnd - 1),
    };
  }

  /*
   * The count of every window of a read, by the week it falls in. A rollup
   * row exists for a minute anything of the services arrived in, so a window
   * with a row and a count of 0 held only what the monitor does not match.
   */
  public static toWeekCounts(data: {
    plan: CountBaselinePlan;
    rows: Array<CountBaselineWindowRow>;
  }): Array<CountBaselineWeekCounts> {
    return data.plan.weeks.map(
      (week: CountBaselineWeek): CountBaselineWeekCounts => {
        const counts: Array<number> = new Array<number>(week.windowCount).fill(
          0,
        );
        let hasRows: boolean = false;

        for (const row of data.rows) {
          const index: number = row.windowIndex - week.firstWindow;

          if (index >= 0 && index < counts.length) {
            counts[index] = row.count;
            hasRows = true;
          }
        }

        return { week, counts, hasRows };
      },
    );
  }

  /*
   * The samples of the earlier weeks read: every window that held something,
   * and the empty windows that are the scope's normal. A week's empty windows
   * count as far as every week has as many. A scope quiet for most of an hour
   * is quiet in each week; one that stopped once is not, and a week of that is
   * left to the weeks around it, as it always was.
   */
  public static getSamples(
    weeks: Array<Array<number>>,
  ): Array<number> | undefined {
    if (weeks.length === 0) {
      return undefined;
    }

    const usualEmptyWindows: number = Math.min(
      ...weeks.map((counts: Array<number>): number => {
        return CountWindowBaseline.getEmptyWindows(counts);
      }),
    );

    return [
      ...new Array<number>(usualEmptyWindows * weeks.length).fill(0),
      ...CountWindowBaseline.getNonEmptyWindows(weeks),
    ];
  }

  /*
   * What the windows of the earlier weeks say, as a per-minute rate. Null
   * without a sample. `weeks` holds the weeks with history, `plan` every week
   * the baseline window asks for: a baseline window of two weeks needs two,
   * and a shorter one all it has. minSamples counts minutes, as it did when a
   * sample was one, so a window of 15 minutes takes a fifteenth as many.
   */
  public static summarize(data: {
    plan: CountBaselinePlan;
    weeks: Array<Array<number>>;
    minSamples?: number | undefined;
  }): CountBaselineSummary | null {
    const samples: Array<number> | undefined = CountWindowBaseline.getSamples(
      data.weeks,
    );
    const stats: CountBaselineStats | null = samples
      ? CountAnomaly.computeStats(samples)
      : null;

    if (!samples || !stats) {
      return null;
    }

    const nonEmpty: Array<number> = CountWindowBaseline.getNonEmptyWindows(
      data.weeks,
    );
    const nonEmptyStats: CountBaselineStats | null =
      nonEmpty.length < samples.length
        ? CountAnomaly.computeStats(nonEmpty)
        : null;

    const toRate: (stats: CountBaselineStats) => CountBaselineStats = (
      windowStats: CountBaselineStats,
    ): CountBaselineStats => {
      return CountWindowBaseline.toRate({ stats: windowStats, ...data.plan });
    };

    const weeksNeeded: number = Math.min(
      EXCEPTION_BASELINE_MINIMUM_WEEKS,
      data.plan.weeks.length,
    );
    const samplesNeeded: number = data.minSamples
      ? Math.ceil(data.minSamples / data.plan.windowMinutes)
      : MetricBaselineService.DEFAULT_MIN_SAMPLES;

    return {
      ...toRate(stats),
      ...(nonEmptyStats ? { nonEmpty: toRate(nonEmptyStats) } : {}),
      isReliable:
        data.weeks.length >= weeksNeeded && stats.sampleCount >= samplesNeeded,
      windowDays: data.plan.windowDays,
      hourOfWeek: data.plan.hourOfWeek,
    };
  }

  /*
   * The baseline of a window, read through `query` from one rollup. The
   * count's filter goes in `countExpression`, not `scopeClause`: every minute
   * the services sent anything returns a row, which is how a week is known
   * to have history though nothing in it matched.
   */
  public static async read(data: {
    tableName: string;
    countExpression: string;
    scopeClause: string;
    windowEnd: Date;
    windowSeconds: number;
    windowDays?: number | undefined;
    minSamples?: number | undefined;
    query: (sql: string) => Promise<Array<JSONObject>>;
  }): Promise<CountBaselineSummary | null> {
    const plan: CountBaselinePlan = CountWindowBaseline.getPlan(data);

    if (plan.weeks.length === 0) {
      return null;
    }

    const rows: Array<JSONObject> = await CountWindowBaseline.readKept({
      tableName: data.tableName,
      statement: CountWindowBaseline.getWindowsSql({ ...data, plan }),
      query: data.query,
      // Every day it reads is one the rollup still holds an hour from now.
      isSettled: (): boolean => {
        return plan.firstDay >= CountWindowBaseline.getSettledSince();
      },
    });

    const weeks: Array<CountBaselineWeekCounts> =
      CountWindowBaseline.toWeekCounts({
        plan,
        rows: rows.map((row: JSONObject): CountBaselineWindowRow => {
          return {
            windowIndex: CountWindowBaseline.toNumber(row["windowIndex"]),
            count: CountWindowBaseline.toNumber(row["c"]),
          };
        }),
      });

    const firstHeardFrom: number | null =
      await CountWindowBaseline.getFirstHeardFrom({ ...data, plan, weeks });

    if (firstHeardFrom === null) {
      return null;
    }

    return CountWindowBaseline.summarize({
      plan,
      minSamples: data.minSamples,
      weeks: CountWindowBaseline.getWeeksHeardFrom({
        plan,
        weeks,
        firstHeardFrom,
      }).map((week: CountBaselineWeekCounts): Array<number> => {
        return week.counts;
      }),
    });
  }

  /*
   * When the monitor's services were first heard from, or null if not by the
   * last week read. A busy scope's oldest week has rows, which answers it for
   * every week after, and it reads nothing more. Only a quiet or a new scope
   * asks, and it has few rows to ask of. As far back as the rollup holds, not
   * just the weeks read: a service that has been quiet through them is not new.
   *
   * It also asks for the first day the rollup still holds an hour from now,
   * which says whether the answer can be kept (isFirstHeardSettled).
   */
  private static async getFirstHeardFrom(data: {
    plan: CountBaselinePlan;
    weeks: Array<CountBaselineWeekCounts>;
    tableName: string;
    scopeClause: string;
    query: (sql: string) => Promise<Array<JSONObject>>;
  }): Promise<number | null> {
    if (data.weeks[data.weeks.length - 1]?.hasRows) {
      return 0;
    }

    const settledSince: string = CountWindowBaseline.getSettledSince();

    const rows: Array<JSONObject> = await CountWindowBaseline.readKept({
      tableName: data.tableName,
      statement: `
      SELECT
        count() AS c,
        toString(min(toDate(day))) AS firstDay,
        countIf(day >= toDate('${settledSince}')) AS settledCount,
        toString(minIf(toDate(day), day >= toDate('${settledSince}'))) AS firstSettledDay
      FROM ${data.tableName}
      WHERE ${data.scopeClause}
        AND day <= toDate('${data.plan.lastDay}')
    `,
      query: data.query,
      isSettled: (answer: Array<JSONObject>): boolean => {
        return CountWindowBaseline.isFirstHeardSettled({
          ...data,
          row: answer[0],
        });
      },
    });

    const row: JSONObject | undefined = rows[0];

    if (!row || CountWindowBaseline.toNumber(row["c"]) === 0) {
      return null;
    }

    return CountWindowBaseline.toDayStart(row["firstDay"]);
  }

  /*
   * Whether what a scope was first heard from holds for the hour it would be
   * kept. Nothing heard holds: only a row that arrives days late could change
   * it. Otherwise the rollup may drop the days it holds before the first it
   * still holds an hour from now, so the scope's first day can move that far,
   * and the answer holds if the same weeks are heard from either way. A scope
   * heard from only on days that may go is read again.
   */
  private static isFirstHeardSettled(data: {
    plan: CountBaselinePlan;
    weeks: Array<CountBaselineWeekCounts>;
    row: JSONObject | undefined;
  }): boolean {
    if (!data.row || CountWindowBaseline.toNumber(data.row["c"]) === 0) {
      return true;
    }

    if (CountWindowBaseline.toNumber(data.row["settledCount"]) === 0) {
      return false;
    }

    const weeksHeardFrom: (day: unknown) => number = (day: unknown): number => {
      return CountWindowBaseline.getWeeksHeardFrom({
        plan: data.plan,
        weeks: data.weeks,
        firstHeardFrom: CountWindowBaseline.toDayStart(day),
      }).length;
    };

    return (
      weeksHeardFrom(data.row["firstDay"]) ===
      weeksHeardFrom(data.row["firstSettledDay"])
    );
  }

  // The weeks that end after the scope was first heard from.
  private static getWeeksHeardFrom(data: {
    plan: CountBaselinePlan;
    weeks: Array<CountBaselineWeekCounts>;
    firstHeardFrom: number;
  }): Array<CountBaselineWeekCounts> {
    const sampleInMs: number = data.plan.windowMinutes * MINUTE_IN_MS;

    return data.weeks.filter((week: CountBaselineWeekCounts): boolean => {
      const weekEnd: number =
        (week.week.firstWindow + week.week.windowCount) * sampleInMs;

      return weekEnd > data.firstHeardFrom;
    });
  }

  /*
   * What a statement reads: kept from a check before, or read now with the
   * baseline's limits (getReadSettings). It is kept for the hour only if
   * `isSettled` says nothing could change it in that time. The key is the
   * statement, which names the scope, the count, the window's minutes and
   * the days and hours read. The cache only saves a read: without it, a
   * check still reads and judges, and a read that fails is not kept.
   */
  private static async readKept(data: {
    tableName: string;
    statement: string;
    query: (sql: string) => Promise<Array<JSONObject>>;
    isSettled: (rows: Array<JSONObject>) => boolean;
  }): Promise<Array<JSONObject>> {
    const key: string = `${data.tableName}:${crypto
      .createHash("sha256")
      .update(data.statement)
      .digest("hex")}`;

    const kept: Array<JSONObject> | null =
      await CountWindowBaseline.getKept(key);

    if (kept) {
      return kept;
    }

    const rows: Array<JSONObject> = await data.query(
      `${data.statement}${CountWindowBaseline.getReadSettings()}`,
    );

    if (data.isSettled(rows)) {
      await CountWindowBaseline.keep(key, rows);
    }

    return rows;
  }

  private static async getKept(key: string): Promise<Array<JSONObject> | null> {
    try {
      const kept: JSONObject | null = await GlobalCache.getJSONObject(
        COUNT_BASELINE_CACHE_NAMESPACE,
        key,
      );
      const rows: unknown = kept?.["rows"];

      return Array.isArray(rows) ? (rows as Array<JSONObject>) : null;
    } catch (err) {
      logger.debug("Could not read a count baseline's rows from cache");
      logger.debug(err);
      return null;
    }
  }

  private static async keep(
    key: string,
    rows: Array<JSONObject>,
  ): Promise<void> {
    try {
      await GlobalCache.setJSON(
        COUNT_BASELINE_CACHE_NAMESPACE,
        key,
        { rows },
        { expiresInSeconds: COUNT_BASELINE_CACHE_SECONDS },
      );
    } catch (err) {
      logger.debug("Could not cache a count baseline's rows");
      logger.debug(err);
    }
  }

  /*
   * The limits a statement is sent with: a search's 45 seconds, after which
   * it fails, instead of holding a check until the client gives up at 58. Not
   * the interactive tier's caps on how much a search may read: a baseline
   * reads what its scope's history holds, not what a person asked to see, so
   * a cap would leave a large scope with no baseline at all, refused again at
   * every check. On ClickHouse 26.7 (#12275), a monitor of every service of a
   * project that judges a day against 90 days read 0.9 GB a check for 50
   * services logging every minute, which the tier's 10 GiB refuses at about
   * 590 such services, and at about 400 with ids of 36 characters. Kept, it
   * is read once an hour.
   */
  public static getReadSettings(): string {
    return getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT });
  }

  // The first day the rollup still holds an hour from now.
  private static getSettledSince(): string {
    return CountWindowBaseline.toDayText(
      OneUptimeDate.getCurrentDate().getTime() -
        COUNT_BASELINE_SETTLED_DAYS * DAY_IN_MS,
    );
  }

  private static getWindowsSql(data: {
    plan: CountBaselinePlan;
    tableName: string;
    countExpression: string;
    scopeClause: string;
  }): string {
    /*
     * A rollup row's minute since the epoch, so a window is the same one here
     * as in the plan. toDate: `day` is stored as a DateTime. The hour of the
     * day is the stored number's, translated: Monday's are stored past 231.
     */
    return `
      SELECT
        intDiv(
          toUInt32(toDate(day)) * 1440 + (${MetricHourBaseline.fromStoredHourSql("hourOfWeek")} % 24) * 60 + minuteOfHour,
          ${data.plan.windowMinutes}
        ) AS windowIndex,
        ${data.countExpression} AS c
      FROM ${data.tableName}
      WHERE ${data.scopeClause}
        AND hourOfWeek IN (${data.plan.hoursOfWeek
          .map((hour: number): number => {
            return MetricHourBaseline.toStoredHour(hour);
          })
          .join(", ")})
        AND day >= toDate('${data.plan.firstDay}')
        AND day <= toDate('${data.plan.lastDay}')
      GROUP BY windowIndex
    `;
  }

  /*
   * Statistics of whole-minute samples, as a per-minute rate of the window.
   * A window that is not a whole number of minutes is a fraction of its
   * sample. What a count varies by chance grows with the time it is counted
   * over, the rest of what it varies by with the square of it, so a short
   * window of a steady scope is as noisy as chance makes it, and a short
   * window of a scope whose rate moves for other reasons moves as much.
   */
  private static toRate(data: {
    stats: CountBaselineStats;
    windowSeconds: number;
    windowMinutes: number;
  }): CountBaselineStats {
    const { stats } = data;
    const fraction: number = data.windowSeconds / (data.windowMinutes * 60);
    const perMinute: number = 60 / data.windowSeconds;

    const scaleSpread: (spread: number, center: number) => number = (
      spread: number,
      center: number,
    ): number => {
      const chance: number = Math.min(spread * spread, center);
      const rest: number = spread * spread - chance;

      return Math.sqrt(fraction * chance + fraction * fraction * rest);
    };

    const inWindow: CountBaselineStats = CountAnomaly.withCountingNoise({
      sampleCount: stats.sampleCount,
      mean: stats.mean * fraction,
      stddev: scaleSpread(stats.stddev, stats.mean),
      median: stats.median * fraction,
      madSigma: scaleSpread(stats.madSigma, stats.median),
      minObserved: stats.minObserved * fraction,
      maxObserved: stats.maxObserved * fraction,
    });

    return {
      sampleCount: inWindow.sampleCount,
      mean: inWindow.mean * perMinute,
      stddev:
        Math.hypot(
          inWindow.stddev,
          COUNT_BASELINE_LEVEL_SPREAD * inWindow.mean,
        ) * perMinute,
      median: inWindow.median * perMinute,
      madSigma:
        Math.hypot(
          inWindow.madSigma,
          COUNT_BASELINE_LEVEL_SPREAD * inWindow.median,
        ) * perMinute,
      minObserved: inWindow.minObserved * perMinute,
      maxObserved: inWindow.maxObserved * perMinute,
    };
  }

  private static getEmptyWindows(counts: Array<number>): number {
    return counts.filter((count: number): boolean => {
      return count === 0;
    }).length;
  }

  private static getNonEmptyWindows(
    weeks: Array<Array<number>>,
  ): Array<number> {
    return weeks.flat().filter((count: number): boolean => {
      return count > 0;
    });
  }

  // The calendar day of an instant, as the text ingest wrote it.
  private static toDayText(time: number): string {
    return OneUptimeDate.toClickhouseDateTime(new Date(time)).substring(0, 10);
  }

  // The start of a day the rollup names, in UTC as ingest wrote it.
  private static toDayStart(day: unknown): number {
    return Date.parse(`${String(day)}T00:00:00Z`);
  }

  private static toNumber(value: unknown): number {
    const number: number = Number(value);

    return Number.isFinite(number) ? number : 0;
  }
}
