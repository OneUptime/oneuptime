import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import MonitorStepExceptionMonitor from "../../../Types/Monitor/MonitorStepExceptionMonitor";
import ObjectID from "../../../Types/ObjectID";
import {
  WindowCount,
  WindowValueCount,
} from "../../Services/AnalyticsDatabaseService";
import ExceptionInstanceService from "../../Services/ExceptionInstanceService";
import TelemetryExceptionService from "../../Services/TelemetryExceptionService";
import AnalyticsQuery from "../../Types/AnalyticsDatabase/Query";
import logger from "../Logger";
import crypto from "crypto";

/*
 * THE EXCEPTIONS A MONITOR DOES NOT COUNT, LEFT OUT AS ITS COUNTS ARE ADDED
 * UP (#12264).
 *
 * Unless an Exceptions monitor counts them (includeResolved,
 * includeArchived), the occurrences of the exceptions marked resolved or
 * archived are not counted: resolving an exception closes, or never opens,
 * its incident. Which exceptions are resolved is kept in Postgres
 * (TelemetryException), their occurrences in ClickHouse, and the
 * fingerprint joins them (TelemetryExceptionService
 * .getResolvedOrArchivedFingerprints).
 *
 * They used to be left out by sending their fingerprints with every read of
 * a check, as a `fingerprint NOT IN [...]` list of up to 5,000 hashes - for
 * a window that holds a handful of fingerprints. ClickHouse refuses a
 * parameter longer than 128 KiB (http_max_field_value_size, counted
 * URL-encoded), so past about 1,790 of them every check of the monitor
 * failed with "Field value too long", and past 5,000 the oldest ones were
 * counted again. Now no read sends them. A read counts its occurrences per
 * fingerprint, and the fingerprints left out are taken out of the sum here:
 *
 *   - the window, once a check (ExceptionInstanceService.countByFingerprint):
 *     what the monitor counts, and the fingerprints the new and regressed
 *     exceptions of an entity filter are the groups of;
 *   - the stretches of the day before it Exception Increase reads, its
 *     buckets and the earlier weeks a learned baseline reads, and a rule's
 *     preview (countKeptPerWindow).
 *
 * A read of the window that counts distinct sessions or installs cannot be
 * added up per fingerprint: it leaves out the fingerprints left out that the
 * window holds (withExcludedOf) - most often none, since an exception that
 * happens again after it was resolved is open again (ingest reopens it).
 *
 * A read with nothing to leave out reads as it always did.
 */

/*
 * The most fingerprints one read of a window is sent to leave out or to
 * keep (withExcludedOf): under the 128 KiB ClickHouse takes of one
 * parameter, about 1,790 hashes, with room to spare.
 */
export const WINDOW_FINGERPRINT_LIST_LIMIT: number = 1500;

// The resolved and archived exceptions a monitor leaves out, by fingerprint.
export class ExcludedExceptions {
  private digest: string | null = null;

  public constructor(private readonly fingerprints: ReadonlySet<string>) {}

  public get size(): number {
    return this.fingerprints.size;
  }

  public has(fingerprint: string): boolean {
    return this.fingerprints.has(fingerprint);
  }

  public values(): Array<string> {
    return Array.from(this.fingerprints);
  }

  /*
   * The fingerprints as one short text, the same in whatever order they
   * were listed (they come most recently seen first): what a count kept to
   * answer later checks with is kept by, with the rest of the monitor's
   * query. "" for none.
   */
  public getDigest(): string {
    if (this.digest === null) {
      this.digest =
        this.fingerprints.size === 0
          ? ""
          : crypto
              .createHash("sha256")
              .update(Array.from(this.fingerprints).sort().join("\n"))
              .digest("hex");
    }

    return this.digest;
  }
}

export const NO_EXCLUDED_EXCEPTIONS: ExcludedExceptions =
  new ExcludedExceptions(new Set<string>());

export default class ExceptionMonitorExclusion {
  public static of(fingerprints: Iterable<string>): ExcludedExceptions {
    const set: Set<string> = new Set<string>(fingerprints);

    return set.size === 0
      ? NO_EXCLUDED_EXCEPTIONS
      : new ExcludedExceptions(set);
  }

  /*
   * The exceptions a monitor leaves out: those resolved, those archived,
   * both, or none, as it says - of its services when it names some.
   */
  public static async read(data: {
    projectId: ObjectID;
    config: Pick<
      MonitorStepExceptionMonitor,
      "includeResolved" | "includeArchived" | "telemetryServiceIds"
    >;
  }): Promise<ExcludedExceptions> {
    const resolved: boolean = !data.config.includeResolved;
    const archived: boolean = !data.config.includeArchived;

    if (!resolved && !archived) {
      return NO_EXCLUDED_EXCEPTIONS;
    }

    return ExceptionMonitorExclusion.of(
      await TelemetryExceptionService.getResolvedOrArchivedFingerprints({
        projectId: data.projectId,
        telemetryServiceIds: data.config.telemetryServiceIds,
        resolved,
        archived,
      }),
    );
  }

  // The occurrences counted per fingerprint, those left out not added.
  public static countKept(
    counts: ReadonlyMap<string, number>,
    excluded: ExcludedExceptions,
  ): number {
    let total: number = 0;

    for (const [fingerprint, count] of counts) {
      if (!excluded.has(fingerprint)) {
        total += count;
      }
    }

    return total;
  }

  // The fingerprints counted that are not left out, in order, "" aside.
  public static keptFingerprints(
    counts: ReadonlyMap<string, number>,
    excluded: ExcludedExceptions,
  ): Array<string> {
    return Array.from(counts.keys())
      .filter((fingerprint: string): boolean => {
        return Boolean(fingerprint) && !excluded.has(fingerprint);
      })
      .sort();
  }

  // The fingerprints counted that are left out, in order.
  public static excludedAmong(
    counts: ReadonlyMap<string, number>,
    excluded: ExcludedExceptions,
  ): Array<string> {
    return Array.from(counts.keys())
      .filter((fingerprint: string): boolean => {
        return excluded.has(fingerprint);
      })
      .sort();
  }

  /*
   * The window's own query, for a read of the window that cannot be added
   * up per fingerprint (distinct sessions, installs, the exceptions an
   * incident names): it leaves out the fingerprints left out that `counts`,
   * the window's occurrences per fingerprint, holds - no condition at all
   * when there are none. More of them than one parameter takes
   * (WINDOW_FINGERPRINT_LIST_LIMIT), it keeps the window's others instead;
   * more of both than that - thousands of fingerprints in one window - it
   * leaves out the first of them and says so.
   */
  public static withExcludedOf(
    query: AnalyticsQuery<ExceptionInstance>,
    counts: ReadonlyMap<string, number>,
    excluded: ExcludedExceptions,
  ): AnalyticsQuery<ExceptionInstance> {
    const leftOut: Array<string> = ExceptionMonitorExclusion.excludedAmong(
      counts,
      excluded,
    );

    if (leftOut.length === 0) {
      return { ...query };
    }

    if (leftOut.length <= WINDOW_FINGERPRINT_LIST_LIMIT) {
      return { ...query, fingerprint: new IncludesNone(leftOut) };
    }

    const kept: Array<string> = Array.from(counts.keys())
      .filter((fingerprint: string): boolean => {
        return !excluded.has(fingerprint);
      })
      .sort();

    if (kept.length <= WINDOW_FINGERPRINT_LIST_LIMIT) {
      // None kept: an IN of nothing, which matches nothing, as it should.
      return { ...query, fingerprint: new Includes(kept) };
    }

    logger.warn(
      `An Exceptions monitor's window holds ${leftOut.length} fingerprints of resolved or archived exceptions and ${kept.length} others; its sessions, installs and listed exceptions leave out the first ${WINDOW_FINGERPRINT_LIST_LIMIT} of them.`,
    );

    return {
      ...query,
      fingerprint: new IncludesNone(
        leftOut.slice(0, WINDOW_FINGERPRINT_LIST_LIMIT),
      ),
    };
  }

  /*
   * How many occurrences a query matches in each window of a time range,
   * those left out not counted: countPerWindow's windows and counts - only
   * the windows something was counted in, the earliest first, with the
   * earliest retentionDate of what each counted when asked
   * (withVisibleUntil) - read per fingerprint and added up here. Nothing
   * to leave out, countPerWindow itself.
   */
  public static async countKeptPerWindow(data: {
    countQuery: AnalyticsQuery<ExceptionInstance>;
    excluded: ExcludedExceptions;
    windowInSeconds: number;
    windowsStartAt?: Date | undefined;
    withVisibleUntil?: boolean | undefined;
  }): Promise<Array<WindowCount>> {
    if (data.excluded.size === 0) {
      return await ExceptionInstanceService.countPerWindow({
        query: data.countQuery,
        timeColumnName: "time",
        windowInSeconds: data.windowInSeconds,
        windowsStartAt: data.windowsStartAt,
        withVisibleUntil: data.withVisibleUntil,
        props: { isRoot: true },
      });
    }

    const windows: Map<number, WindowCount> = new Map<number, WindowCount>();

    await ExceptionInstanceService.countPerWindowAndValue({
      query: data.countQuery,
      timeColumnName: "time",
      valueColumnName: "fingerprint",
      windowInSeconds: data.windowInSeconds,
      windowsStartAt: data.windowsStartAt,
      withVisibleUntil: data.withVisibleUntil,
      props: { isRoot: true },
      onRow: (row: WindowValueCount): void => {
        if (row.count <= 0 || data.excluded.has(row.value)) {
          return;
        }

        const startMs: number = row.time.getTime();
        const window: WindowCount | undefined = windows.get(startMs);

        if (!window) {
          windows.set(startMs, {
            time: row.time,
            count: row.count,
            ...(row.visibleUntil ? { visibleUntil: row.visibleUntil } : {}),
          });
          return;
        }

        window.count += row.count;

        if (
          row.visibleUntil &&
          (!window.visibleUntil ||
            row.visibleUntil.getTime() < window.visibleUntil.getTime())
        ) {
          window.visibleUntil = row.visibleUntil;
        }
      },
    });

    return Array.from(windows.values()).sort(
      (a: WindowCount, b: WindowCount): number => {
        return a.time.getTime() - b.time.getTime();
      },
    );
  }
}
