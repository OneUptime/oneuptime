import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis from "../../Infrastructure/Redis";
import logger from "../Logger";
import QueueWorkersHealthUtil, {
  InstallationHealthOwnChecks,
} from "../../../Types/InstallationHealth/QueueWorkersHealth";

/*
 * WHEN ONEUPTIME'S OWN CHECKS LAST RAN (#12927).
 *
 * Master admins hear that email, the probes, Valkey or PostgreSQL fail from
 * a scheduled job (ServerAlerts:TellMasterAdmins), and that the server runs
 * out of room from another (InstanceHealth:EvaluateInstanceCapacity). Both
 * run as background jobs, every five minutes: when they stop, nothing tells
 * anyone - not even that they stopped. So each run that finishes records
 * its time here, in Valkey, and OneUptime Health says when one has not run
 * for 15 minutes (QueueWorkersHealth): a dead man's switch.
 *
 * The record is a timestamp, the same for every server, and outlives a
 * restart of any of them. With none recorded - a Valkey that was emptied,
 * or a job that never ran - a check is late once the server that reads it
 * has run for 15 minutes without one.
 */

export enum OwnCheck {
  // ServerAlerts:TellMasterAdmins.
  ServerAlerts = "server-alerts",
  // InstanceHealth:EvaluateInstanceCapacity.
  InstanceCapacity = "instance-capacity",
}

const OWN_CHECK_RUNS_NAMESPACE: string = "own-check-last-run";

// Long past anything late: only so a check no release runs any more is not kept for good.
const OWN_CHECK_RUN_TTL_IN_SECONDS: number = 7 * 24 * 60 * 60;

// When this process started: the earliest time it can say a check did not run.
const PROCESS_STARTED_AT: Date = new Date(
  Date.now() - Math.round(process.uptime() * 1000),
);

export default class OwnCheckRuns {
  // Records that `check` ran just now. Never throws: a run is never failed by its record.
  public static async record(
    check: OwnCheck,
    at: Date = new Date(),
  ): Promise<void> {
    try {
      await GlobalCache.setString(
        OWN_CHECK_RUNS_NAMESPACE,
        check,
        at.toISOString(),
        { expiresInSeconds: OWN_CHECK_RUN_TTL_IN_SECONDS },
      );
    } catch (err) {
      logger.warn(
        `Could not record that OneUptime's own check ${check} ran: ${(err as Error)?.message || String(err)}`,
      );
    }
  }

  // When `check` last ran; null when no run is recorded. Throws when Valkey cannot be read.
  public static async getLastRun(check: OwnCheck): Promise<Date | null> {
    const value: string | null = await GlobalCache.getString(
      OWN_CHECK_RUNS_NAMESPACE,
      check,
    );

    if (!value) {
      return null;
    }

    const at: Date = new Date(value);

    return Number.isNaN(at.getTime()) ? null : at;
  }

  /*
   * Which of OneUptime's own checks are late, for OneUptime Health; null
   * when their runs could not be read - Valkey does not answer - so the
   * check is not counted as made.
   */
  public static async getOwnChecks(
    data: { now?: Date | undefined; watchingSince?: Date | undefined } = {},
  ): Promise<InstallationHealthOwnChecks | null> {
    if (!Redis.isConnected()) {
      return null;
    }

    try {
      const [alertsLastRunAt, capacityLastRunAt]: [Date | null, Date | null] =
        await Promise.all([
          OwnCheckRuns.getLastRun(OwnCheck.ServerAlerts),
          OwnCheckRuns.getLastRun(OwnCheck.InstanceCapacity),
        ]);

      return QueueWorkersHealthUtil.getOwnChecks({
        alertsLastRunAt,
        capacityLastRunAt,
        watchingSince: data.watchingSince || PROCESS_STARTED_AT,
        now: data.now || new Date(),
      });
    } catch (err) {
      logger.warn(
        `Could not read when OneUptime's own checks last ran: ${(err as Error)?.message || String(err)}`,
      );
      return null;
    }
  }
}
