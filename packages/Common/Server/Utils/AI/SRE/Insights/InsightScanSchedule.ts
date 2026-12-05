import GlobalCache from "../../../../Infrastructure/GlobalCache";
import ObjectID from "../../../../../Types/ObjectID";
import { INSIGHT_SCAN_EVERY_MINUTES } from "../../../../../Types/AI/TelemetryAi";
import logger from "../../../Logger";
import { InsightLookSchedule } from "./Types";

/*
 * WHERE THE INSIGHT SCAN GOT TO, AND WHICH OF A PROJECT'S LOOKS ARE DUE.
 *
 * The scan (InsightScanner.scanAllProjects) goes through every project with
 * AI Insights or a telemetry lane on, a few at a time, and stops starting
 * projects as its run's time runs out. Three things keep that fair and
 * exact however long the list is:
 *
 *   - THE CURSOR. A run that stops at its deadline leaves the last project
 *     it started; the next run starts after it, and goes round to the start
 *     of the list. Every project is reached once a round, wherever it sits
 *     in the list, instead of the first ones every run and the last ones
 *     never.
 *
 *   - THE LOOKS. A look that runs less often than every scan - a telemetry
 *     lane's hourly look, Data Drift's daily one - is claimed once per period
 *     for each project, by the first scan of the project in the period. It
 *     used to run only when the project's turn came in the first minutes of
 *     the hour (or of 06:00 UTC), so a project reached later in a long scan
 *     never had it.
 *
 *   - THE LEASE. A project is scanned by one scan at a time: two at once
 *     would both find no insight for a finding, and both file it (insights
 *     are not unique on their fingerprint).
 *
 * All three live in Valkey. A Valkey that cannot be reached leaves the scan
 * as it was before them: from the start of the list, each look on the
 * scan's first tick of its period, and no lease - the run's own lock
 * (CronLock) still keeps two runs apart.
 */

export const INSIGHT_SCAN_SCHEDULE_NAMESPACE: string = "ai-insight-scan";

// How long a run's cursor is kept: a scan that stopped for a day starts again from the top.
export const INSIGHT_SCAN_CURSOR_TTL_IN_SECONDS: number = 24 * 60 * 60;

/*
 * How long a project's scan holds its lease: as long as a run may go on,
 * with its grace (InsightScanner's time limit). A worker that dies mid-scan
 * leaves the project to the next round at the latest.
 */
export const INSIGHT_PROJECT_SCAN_LEASE_IN_SECONDS: number = 15 * 60;

const CURSOR_KEY: string = "cursor";

const MILLISECONDS_IN_A_MINUTE: number = 60 * 1000;

function minutesSinceEpoch(at: Date): number {
  return Math.floor(at.getTime() / MILLISECONDS_IN_A_MINUTE);
}

// The look runs on every scan: its period is no longer than the scan's own.
export function isLookOnEveryScan(look: InsightLookSchedule): boolean {
  return look.everyMinutes <= INSIGHT_SCAN_EVERY_MINUTES;
}

// Which of the look's periods `at` falls in, counted from the epoch.
export function getLookPeriod(look: InsightLookSchedule, at: Date): number {
  return Math.floor(
    (minutesSinceEpoch(at) - look.offsetMinutes) / look.everyMinutes,
  );
}

/*
 * The clock's answer, without Valkey: whether a scan at `at` is the first
 * of the look's period - in its first INSIGHT_SCAN_EVERY_MINUTES.
 */
export function isLookTick(look: InsightLookSchedule, at: Date): boolean {
  if (isLookOnEveryScan(look)) {
    return true;
  }

  const minutesIntoPeriod: number =
    (((minutesSinceEpoch(at) - look.offsetMinutes) % look.everyMinutes) +
      look.everyMinutes) %
    look.everyMinutes;

  return minutesIntoPeriod < INSIGHT_SCAN_EVERY_MINUTES;
}

// Looks with the same schedule are one claim: they run on the same scan.
export function getLookKey(look: InsightLookSchedule): string {
  return `every-${look.everyMinutes}-at-${look.offsetMinutes}`;
}

export interface InsightProjectScanLease {
  // Whether this scan may go on: another one holds the project when false.
  isTaken: boolean;
  // Gives the lease back. Never throws; does nothing without a lease.
  release: () => Promise<void>;
}

const noop: () => Promise<void> = async (): Promise<void> => {
  // Nothing to give back.
};

export default class InsightScanSchedule {
  /*
   * Claims the look's current period for the project: true for the first
   * scan of the project in the period, false for every later one. Without
   * Valkey, the clock decides at `fallbackAt` - the start of the scan's run,
   * so one run decides alike for every project it reaches.
   */
  public static async claimLook(data: {
    projectId: ObjectID;
    look: InsightLookSchedule;
    at: Date;
    fallbackAt: Date;
  }): Promise<boolean> {
    if (isLookOnEveryScan(data.look)) {
      return true;
    }

    const key: string = `look-${data.projectId.toString()}-${getLookKey(
      data.look,
    )}-${getLookPeriod(data.look, data.at)}`;

    try {
      return await GlobalCache.setStringIfNotExists(
        INSIGHT_SCAN_SCHEDULE_NAMESPACE,
        key,
        "1",
        {
          // Kept past its period: the period's later scans find it.
          expiresInSeconds: data.look.everyMinutes * 60 * 2,
        },
      );
    } catch (error) {
      logger.debug(
        `AI Insights: could not claim a look for project ${data.projectId.toString()}, the clock decides: ${error}`,
      );
      return isLookTick(data.look, data.fallbackAt);
    }
  }

  /*
   * Takes the project for one scan. Without Valkey the scan goes on without
   * a lease, as a cron run goes on without its lock.
   */
  public static async takeProjectScan(
    projectId: ObjectID,
  ): Promise<InsightProjectScanLease> {
    const key: string = `lease-${projectId.toString()}`;
    const holder: string = ObjectID.generate().toString();

    let isTaken: boolean;

    try {
      isTaken = await GlobalCache.setStringIfNotExists(
        INSIGHT_SCAN_SCHEDULE_NAMESPACE,
        key,
        holder,
        { expiresInSeconds: INSIGHT_PROJECT_SCAN_LEASE_IN_SECONDS },
      );
    } catch (error) {
      logger.debug(
        `AI Insights: could not take the scan lease of project ${projectId.toString()}, scanning without it: ${error}`,
      );
      return { isTaken: true, release: noop };
    }

    if (!isTaken) {
      return { isTaken: false, release: noop };
    }

    return {
      isTaken: true,
      release: async (): Promise<void> => {
        try {
          // Only this scan's own lease: one that ran past it may be another's now.
          await GlobalCache.deleteKeyIfValue(
            INSIGHT_SCAN_SCHEDULE_NAMESPACE,
            key,
            holder,
          );
        } catch (error) {
          logger.debug(
            `AI Insights: could not give back the scan lease of project ${projectId.toString()}; it lapses on its own: ${error}`,
          );
        }
      },
    };
  }

  // The last project the previous run started, or null to start from the top.
  public static async readCursor(): Promise<ObjectID | null> {
    try {
      const value: string | null = await GlobalCache.getString(
        INSIGHT_SCAN_SCHEDULE_NAMESPACE,
        CURSOR_KEY,
      );

      return value && ObjectID.isValidUUID(value) ? new ObjectID(value) : null;
    } catch (error) {
      logger.debug(
        `AI Insights: could not read where the last scan stopped, starting from the top: ${error}`,
      );
      return null;
    }
  }

  /*
   * Where the next run starts: after `lastStartedProjectId`, or from the
   * top (null) once a run went round every project.
   */
  public static async saveCursor(
    lastStartedProjectId: ObjectID | null,
  ): Promise<void> {
    try {
      if (!lastStartedProjectId) {
        await GlobalCache.deleteKey(
          INSIGHT_SCAN_SCHEDULE_NAMESPACE,
          CURSOR_KEY,
        );
        return;
      }

      await GlobalCache.setString(
        INSIGHT_SCAN_SCHEDULE_NAMESPACE,
        CURSOR_KEY,
        lastStartedProjectId.toString(),
        { expiresInSeconds: INSIGHT_SCAN_CURSOR_TTL_IN_SECONDS },
      );
    } catch (error) {
      logger.debug(
        `AI Insights: could not save where the scan stopped; the next run starts from the top: ${error}`,
      );
    }
  }
}
